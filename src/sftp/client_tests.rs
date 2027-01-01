//! Tests of [`RemoteSftpClient`] against an in-process SFTP server that behaves like OpenSSH's.

use std::collections::HashMap;
use std::fs;
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Packet, SftpHandle, Status,
    StatusCode, Version,
};
use russh_sftp::server::{Handler, StatusReply};
use tokio::sync::mpsc;

use super::*;

/// Faults a test can switch on while the client is connected.
#[derive(Default)]
struct Faults {
    disk_full: AtomicBool,
    chmod_refused: AtomicBool,
    dates_refused: AtomicBool,
    /// Never answer a read with more than this (0: no limit).
    max_read: AtomicUsize,
    /// Files written to disk, by a server that offers to do so.
    offers_fsync: AtomicBool,
    fsyncs: AtomicUsize,
}

enum Node {
    File(fs::File),
    Dir { path: PathBuf, listed: bool },
}

/// The behaviours of `sftp-server` that matter here: opening without `CREATE` fails on a missing
/// file, the mode given to `open` goes through the umask, and `RENAME` never overwrites.
struct OpenSshLike {
    home: PathBuf,
    faults: Arc<Faults>,
    nodes: HashMap<SftpHandle, Node>,
    next: u32,
}

type Reply<T> = Result<T, StatusReply>;

fn io_status(err: std::io::Error) -> StatusReply {
    let code = match err.kind() {
        ErrorKind::NotFound => StatusCode::NoSuchFile,
        ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    };
    code.with_message(err.to_string())
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Success".into(),
        language_tag: String::new(),
    }
}

fn attrs_of(meta: &fs::Metadata) -> FileAttributes {
    FileAttributes {
        size: Some(meta.len()),
        uid: Some(meta.uid()),
        gid: Some(meta.gid()),
        permissions: Some(meta.mode()),
        atime: Some(meta.atime() as u32),
        mtime: Some(meta.mtime() as u32),
        ..FileAttributes::empty()
    }
}

impl OpenSshLike {
    fn add(&mut self, node: Node) -> SftpHandle {
        self.next += 1;
        // Four bytes as with OpenSSH, and here never valid text.
        let handle = SftpHandle::from(&(u32::MAX - self.next).to_be_bytes());
        self.nodes.insert(handle.clone(), node);
        handle
    }

    fn file(&mut self, handle: &SftpHandle) -> Reply<&mut fs::File> {
        match self.nodes.get_mut(handle) {
            Some(Node::File(f)) => Ok(f),
            _ => Err(StatusCode::Failure.into()),
        }
    }

    fn apply(&self, file: &fs::File, attrs: &FileAttributes) -> Reply<()> {
        if let Some(mode) = attrs.permissions {
            if self.faults.chmod_refused.load(Ordering::Relaxed) {
                return Err(StatusCode::PermissionDenied.into());
            }
            file.set_permissions(fs::Permissions::from_mode(mode & 0o7777))
                .map_err(io_status)?;
        }
        if let Some(mtime) = attrs.mtime {
            if self.faults.dates_refused.load(Ordering::Relaxed) {
                return Err(StatusCode::PermissionDenied.into());
            }
            file.set_modified(UNIX_EPOCH + Duration::from_secs(mtime.into()))
                .map_err(io_status)?;
        }
        Ok(())
    }
}

impl Handler for OpenSshLike {
    type Error = StatusReply;

    fn unimplemented(&self) -> StatusReply {
        StatusCode::OpUnsupported.into()
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Reply<Version> {
        let mut version = Version::new();
        if self.faults.offers_fsync.load(Ordering::Relaxed) {
            let name = "fsync@openssh.com".to_string();
            version.extensions.insert(name, "1".to_string());
        }
        Ok(version)
    }

    async fn extended(&mut self, id: u32, request: String, _: Vec<u8>) -> Reply<Packet> {
        assert_eq!(request, "fsync@openssh.com");
        self.faults.fsyncs.fetch_add(1, Ordering::Relaxed);
        Ok(Packet::Status(ok(id)))
    }

    async fn open(
        &mut self,
        id: u32,
        filename: String,
        pflags: OpenFlags,
        attrs: FileAttributes,
    ) -> Reply<Handle> {
        let file = fs::OpenOptions::from(pflags)
            .mode(attrs.permissions.unwrap_or(0o666) & 0o7777)
            .open(filename)
            .map_err(io_status)?;
        let handle = self.add(Node::File(file));
        Ok(Handle { id, handle })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Reply<Status> {
        self.nodes.remove(&handle);
        Ok(ok(id))
    }

    async fn read(&mut self, id: u32, handle: SftpHandle, offset: u64, len: u32) -> Reply<Data> {
        let len = match self.faults.max_read.load(Ordering::Relaxed) {
            0 => len as usize,
            max => max.min(len as usize),
        };
        let file = self.file(&handle)?;
        let mut data = vec![0; len];
        file.seek(SeekFrom::Start(offset)).map_err(io_status)?;
        let n = file.read(&mut data).map_err(io_status)?;
        if n == 0 {
            return Err(StatusCode::Eof.into());
        }
        data.truncate(n);
        Ok(Data { id, data })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Reply<Status> {
        if self.faults.disk_full.load(Ordering::Relaxed) {
            return Err(StatusCode::Failure.with_message("No space left on device"));
        }
        let file = self.file(&handle)?;
        file.seek(SeekFrom::Start(offset)).map_err(io_status)?;
        file.write_all(&data).map_err(io_status)?;
        Ok(ok(id))
    }

    async fn stat(&mut self, id: u32, path: String) -> Reply<Attrs> {
        let attrs = attrs_of(&fs::metadata(path).map_err(io_status)?);
        Ok(Attrs { id, attrs })
    }

    async fn lstat(&mut self, id: u32, path: String) -> Reply<Attrs> {
        let attrs = attrs_of(&fs::symlink_metadata(path).map_err(io_status)?);
        Ok(Attrs { id, attrs })
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Reply<Attrs> {
        let attrs = attrs_of(&self.file(&handle)?.metadata().map_err(io_status)?);
        Ok(Attrs { id, attrs })
    }

    async fn setstat(&mut self, id: u32, path: String, attrs: FileAttributes) -> Reply<Status> {
        self.apply(&fs::File::open(path).map_err(io_status)?, &attrs)?;
        Ok(ok(id))
    }

    async fn fsetstat(
        &mut self,
        id: u32,
        handle: SftpHandle,
        attrs: FileAttributes,
    ) -> Reply<Status> {
        let file = self.file(&handle)?.try_clone().map_err(io_status)?;
        self.apply(&file, &attrs)?;
        Ok(ok(id))
    }

    async fn opendir(&mut self, id: u32, path: String) -> Reply<Handle> {
        fs::read_dir(&path).map_err(io_status)?;
        let handle = self.add(Node::Dir {
            path: path.into(),
            listed: false,
        });
        Ok(Handle { id, handle })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Reply<Name> {
        let Some(Node::Dir { path, listed }) = self.nodes.get_mut(&handle) else {
            return Err(StatusCode::Failure.into());
        };
        if std::mem::replace(listed, true) {
            return Err(StatusCode::Eof.into());
        }
        let mut names = vec![".".to_string(), "..".to_string()];
        for entry in fs::read_dir(&*path).map_err(io_status)? {
            names.push(entry.map_err(io_status)?.file_name().into_string().unwrap());
        }
        let mut files = Vec::new();
        for name in names {
            let meta = fs::symlink_metadata(path.join(&name)).map_err(io_status)?;
            files.push(File::new(name, attrs_of(&meta)));
        }
        Ok(Name { id, files })
    }

    async fn remove(&mut self, id: u32, filename: String) -> Reply<Status> {
        fs::remove_file(filename).map_err(io_status)?;
        Ok(ok(id))
    }

    async fn mkdir(&mut self, id: u32, path: String, _attrs: FileAttributes) -> Reply<Status> {
        fs::DirBuilder::new()
            .mode(0o777)
            .create(path)
            .map_err(io_status)?;
        Ok(ok(id))
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Reply<Status> {
        fs::remove_dir(path).map_err(io_status)?;
        Ok(ok(id))
    }

    async fn realpath(&mut self, id: u32, path: String) -> Reply<Name> {
        let real = fs::canonicalize(self.home.join(path)).map_err(io_status)?;
        Ok(Name {
            id,
            files: vec![File::dummy(real.to_str().unwrap())],
        })
    }

    async fn rename(&mut self, id: u32, oldpath: String, newpath: String) -> Reply<Status> {
        if fs::symlink_metadata(&newpath).is_ok() {
            return Err(StatusCode::Failure.into());
        }
        fs::rename(oldpath, newpath).map_err(io_status)?;
        Ok(ok(id))
    }
}

struct Bench {
    _tmp: tempfile::TempDir,
    remote: PathBuf,
    local: PathBuf,
    faults: Arc<Faults>,
    client: RemoteSftpClient,
}

impl Bench {
    async fn new() -> Self {
        Self::with(Faults::default()).await
    }

    async fn with(faults: Faults) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let (remote, local) = (root.join("remote"), root.join("local"));
        fs::create_dir(&remote).unwrap();
        fs::create_dir(&local).unwrap();
        let faults = Arc::new(faults);
        let (ours, theirs) = tokio::io::duplex(256 * 1024);
        russh_sftp::server::run(
            theirs,
            OpenSshLike {
                home: remote.clone(),
                faults: Arc::clone(&faults),
                nodes: HashMap::new(),
                next: 0,
            },
        )
        .await;
        let client = RemoteSftpClient::from_stream("bench", ours).await.unwrap();
        Self {
            _tmp: tmp,
            remote,
            local,
            faults,
            client,
        }
    }

    fn rpath(&self, name: &str) -> String {
        self.remote.join(name).to_str().unwrap().to_string()
    }

    async fn upload(&self, name: &str) -> anyhow::Result<Vec<String>> {
        let batch = TransferBatch::new(TransferDirection::Upload, Arc::default(), |_| {});
        self.upload_batch(name, &batch).await
    }

    async fn upload_batch(&self, name: &str, batch: &TransferBatch) -> anyhow::Result<Vec<String>> {
        let mut items = crate::sftp::local::list_dir(&self.local, true, SftpSort::Name)?;
        items.retain(|e| e.name == name);
        assert_eq!(items.len(), 1, "{name}");
        self.client
            .upload(&items, self.remote.to_str().unwrap(), batch)
            .await
    }

    /// Download `name`, cancelling as soon as the first bytes arrive when `cancel` is set.
    async fn download(&self, name: &str, cancel: bool) -> anyhow::Result<Vec<String>> {
        let flag = Arc::new(AtomicBool::new(false));
        let batch = TransferBatch::new(TransferDirection::Download, Arc::clone(&flag), move |p| {
            if cancel && p.transferred > 0 {
                flag.store(true, Ordering::Relaxed);
            }
        });
        self.download_batch(name, &batch).await
    }

    async fn download_batch(
        &self,
        name: &str,
        batch: &TransferBatch,
    ) -> anyhow::Result<Vec<String>> {
        let items = self.remote_items(name).await;
        self.client.download(&items, &self.local, batch).await
    }

    async fn remote_items(&self, name: &str) -> Vec<FileEntry> {
        let dir = self.remote.to_str().unwrap();
        let mut items = self
            .client
            .list_dir(dir, true, SftpSort::Name)
            .await
            .unwrap();
        items.retain(|e| e.name == name);
        assert_eq!(items.len(), 1, "{name}");
        items
    }
}

fn put(path: &Path, content: &str, mode: u32) {
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn mode_of(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// `mode` minus the umask of this process.
fn masked(mode: u32) -> u32 {
    let dir = tempfile::tempdir().unwrap();
    let probe = dir.path().join("probe");
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&probe)
        .unwrap();
    mode_of(&probe)
}

#[tokio::test]
async fn removing_a_link_never_touches_what_it_points_to() {
    let b = Bench::new().await;
    fs::create_dir_all(b.remote.join("releases/42")).unwrap();
    put(&b.remote.join("releases/42/app.jar"), "jar", 0o644);
    symlink("releases/42", b.remote.join("current")).unwrap();
    symlink("gone", b.remote.join("dangling")).unwrap();

    b.client.remove(&b.rpath("current")).await.unwrap();
    b.client.remove(&b.rpath("dangling")).await.unwrap();
    assert_eq!(names(&b.remote), ["releases"]);
    assert_eq!(names(&b.remote.join("releases/42")), ["app.jar"]);

    // A real directory goes away as a whole, links inside it included, their targets excluded.
    fs::create_dir(b.remote.join("old")).unwrap();
    put(&b.remote.join("old/file"), "x", 0o644);
    symlink("../releases/42", b.remote.join("old/link")).unwrap();
    b.client.remove(&b.rpath("old")).await.unwrap();
    assert_eq!(names(&b.remote), ["releases"]);
    assert_eq!(names(&b.remote.join("releases/42")), ["app.jar"]);

    assert!(b.client.remove(&b.rpath("missing")).await.is_err());
}

#[tokio::test]
async fn creates_and_overwrites_remote_files() {
    let b = Bench::new().await;
    b.client.create_empty_file(&b.rpath("empty")).await.unwrap();
    assert_eq!(fs::read(b.remote.join("empty")).unwrap(), b"");
    let err = b.client.create_empty_file(&b.rpath("empty")).await;
    assert!(err.unwrap_err().to_string().contains("already exists"));

    b.client
        .write_bytes(&b.rpath("new.conf"), b"one")
        .await
        .unwrap();
    assert_eq!(mode_of(&b.remote.join("new.conf")), masked(0o666));
    b.client
        .write_bytes(&b.rpath("new.conf"), b"two, longer")
        .await
        .unwrap();
    assert_eq!(fs::read(b.remote.join("new.conf")).unwrap(), b"two, longer");
    assert_eq!(names(&b.remote), ["empty", "new.conf"]);
}

#[tokio::test]
async fn failed_writes_are_reported_and_leave_the_original() {
    let b = Bench::new().await;
    put(&b.remote.join("app.conf"), "original", 0o640);
    put(&b.local.join("app.conf"), "replacement", 0o644);

    b.faults.disk_full.store(true, Ordering::Relaxed);
    let err = b.client.write_bytes(&b.rpath("app.conf"), b"edited").await;
    assert!(format!("{:#}", err.unwrap_err()).contains("No space left"));
    assert!(b.upload("app.conf").await.is_err());
    b.faults.disk_full.store(false, Ordering::Relaxed);

    // Without its permissions a private file could become readable: refuse instead.
    b.faults.chmod_refused.store(true, Ordering::Relaxed);
    let err = b.upload("app.conf").await.unwrap_err();
    assert!(format!("{err:#}").contains("permissions"), "{err:#}");

    assert_eq!(fs::read(b.remote.join("app.conf")).unwrap(), b"original");
    assert_eq!(mode_of(&b.remote.join("app.conf")), 0o640);
    assert_eq!(names(&b.remote), ["app.conf"]);

    fs::create_dir(b.local.join("app")).unwrap();
    fs::create_dir(b.remote.join("dir")).unwrap();
    put(&b.local.join("dir"), "a file", 0o644);
    assert!(b.upload("dir").await.is_err());
    assert_eq!(names(&b.remote), ["app.conf", "dir"]);
}

#[tokio::test]
async fn transfers_keep_permissions() {
    let b = Bench::new().await;
    // New files take the mode of the source, minus the umask.
    put(&b.local.join("deploy.sh"), "up", 0o755);
    put(&b.local.join("id_key"), "up", 0o600);
    put(&b.remote.join("secret.env"), "down", 0o600);
    put(&b.remote.join("tool"), "down", 0o755);
    b.upload("deploy.sh").await.unwrap();
    b.upload("id_key").await.unwrap();
    b.download("secret.env", false).await.unwrap();
    b.download("tool", false).await.unwrap();
    assert_eq!(mode_of(&b.remote.join("deploy.sh")), masked(0o755));
    assert_eq!(mode_of(&b.remote.join("id_key")), 0o600);
    assert_eq!(mode_of(&b.local.join("secret.env")), 0o600);
    assert_eq!(mode_of(&b.local.join("tool")), masked(0o755));

    // Existing files keep their own.
    put(&b.local.join("kept"), "from local", 0o644);
    put(&b.remote.join("kept"), "from remote", 0o4750);
    b.upload("kept").await.unwrap();
    assert_eq!(fs::read(b.remote.join("kept")).unwrap(), b"from local");
    assert_eq!(mode_of(&b.remote.join("kept")), 0o4750);
    b.client
        .write_bytes(&b.rpath("kept"), b"edited")
        .await
        .unwrap();
    assert_eq!(mode_of(&b.remote.join("kept")), 0o4750);
    put(&b.local.join("kept"), "old", 0o600);
    b.download("kept", false).await.unwrap();
    assert_eq!(fs::read(b.local.join("kept")).unwrap(), b"edited");
    assert_eq!(mode_of(&b.local.join("kept")), 0o600);
}

#[tokio::test]
async fn transfers_keep_dates() {
    let old = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    let set = |path: &Path, date| fs::File::open(path).unwrap().set_modified(date).unwrap();
    let date = |path: PathBuf| fs::metadata(path).unwrap().modified().unwrap();
    let copied = ["tree", "tree/sub", "tree/sub/file"];

    let b = Bench::new().await;
    for (from, to) in [(&b.local, &b.remote), (&b.remote, &b.local)] {
        let _ = fs::remove_dir_all(to.join("tree"));
        fs::create_dir_all(from.join("tree/sub")).unwrap();
        put(&from.join("tree/sub/file"), "content", 0o644);
        for path in copied.iter().rev() {
            set(&from.join(path), old);
        }
        // The second time, everything is already there.
        for _ in 0..2 {
            if from == &b.local {
                b.upload("tree").await.unwrap();
            } else {
                b.download("tree", false).await.unwrap();
            }
            for path in copied {
                assert_eq!(date(to.join(path)), old, "{path} in {}", to.display());
            }
        }
    }

    // An edited file is a new version, not a copy.
    b.client
        .write_bytes(&b.rpath("tree/sub/file"), b"edited")
        .await
        .unwrap();
    assert!(date(b.remote.join("tree/sub/file")) > old);

    // A server that refuses to change dates still gets the files.
    b.faults.dates_refused.store(true, Ordering::Relaxed);
    put(&b.local.join("plain"), "content", 0o644);
    set(&b.local.join("plain"), old);
    b.upload("plain").await.unwrap();
    assert_eq!(fs::read(b.remote.join("plain")).unwrap(), b"content");
    assert!(date(b.remote.join("plain")) > old);
}

#[tokio::test]
async fn directory_transfers_keep_private_directories_private() {
    let b = Bench::new().await;
    for root in [&b.local, &b.remote] {
        let name = if root == &b.local { "up" } else { "down" };
        fs::create_dir_all(root.join(name).join("keys")).unwrap();
        put(&root.join(name).join("keys/id"), "k", 0o600);
        fs::set_permissions(
            root.join(name).join("keys"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
    }
    b.upload("up").await.unwrap();
    b.download("down", false).await.unwrap();
    assert_eq!(mode_of(&b.remote.join("up/keys")), 0o700);
    assert_eq!(mode_of(&b.remote.join("up/keys/id")), 0o600);
    assert_eq!(mode_of(&b.local.join("down/keys")), 0o700);
    assert_eq!(mode_of(&b.local.join("down/keys/id")), 0o600);

    // Uploading again into directories that already exist is fine.
    b.upload("up").await.unwrap();
}

#[tokio::test]
async fn writes_go_through_symlinks() {
    let b = Bench::new().await;
    for root in [&b.local, &b.remote] {
        fs::create_dir(root.join("shared")).unwrap();
        put(&root.join("shared/app.conf"), "old", 0o640);
        symlink("shared/app.conf", root.join("app.conf")).unwrap();
    }
    let remote_real = b.remote.join("shared/app.conf");

    b.client
        .write_bytes(&b.rpath("app.conf"), b"edited")
        .await
        .unwrap();
    assert_eq!(fs::read(&remote_real).unwrap(), b"edited");

    b.download("app.conf", false).await.unwrap();
    assert_eq!(
        fs::read(b.local.join("shared/app.conf")).unwrap(),
        b"edited"
    );

    fs::write(b.local.join("shared/app.conf"), "sent back").unwrap();
    b.upload("app.conf").await.unwrap();
    assert_eq!(fs::read(&remote_real).unwrap(), b"sent back");

    for root in [&b.local, &b.remote] {
        assert!(root.join("app.conf").is_symlink());
        assert_eq!(mode_of(&root.join("shared/app.conf")), 0o640);
        assert_eq!(names(root), ["app.conf", "shared"]);
        assert_eq!(names(&root.join("shared")), ["app.conf"]);
    }
}

/// Bytes whose order matters, `len` of them.
fn numbered(len: usize) -> Vec<u8> {
    (0..len as u32 / 4 + 1)
        .flat_map(u32::to_le_bytes)
        .take(len)
        .collect()
}

/// Carry bytes from `from` to `to`, each arriving `delay` after it was sent, and no more than
/// `rate` per second.
async fn delayed(
    mut from: impl tokio::io::AsyncRead + Unpin,
    mut to: impl tokio::io::AsyncWrite + Unpin,
    delay: Duration,
    rate: f64,
) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let read = async move {
        let mut buf = vec![0; 256 * 1024];
        while let Ok(n @ 1..) = from.read(&mut buf).await {
            let _ = tx.send((tokio::time::Instant::now() + delay, buf[..n].to_vec()));
        }
    };
    let write = async move {
        while let Some((due, bytes)) = rx.recv().await {
            tokio::time::sleep_until(due).await;
            tokio::time::sleep(Duration::from_secs_f64(bytes.len() as f64 / rate)).await;
            if to.write_all(&bytes).await.is_err() {
                break;
            }
        }
    };
    tokio::join!(read, write);
}

const ROUND_TRIP: Duration = Duration::from_millis(100);

/// Another connection to the server of `b`, [`ROUND_TRIP`] away. For tests with a paused clock.
async fn far_client(b: &Bench, rate: f64) -> RemoteSftpClient {
    let (ours, near) = tokio::io::duplex(4 * 1024 * 1024);
    let (far, theirs) = tokio::io::duplex(4 * 1024 * 1024);
    russh_sftp::server::run(
        theirs,
        OpenSshLike {
            home: b.remote.clone(),
            faults: Arc::clone(&b.faults),
            nodes: HashMap::new(),
            next: 0,
        },
    )
    .await;
    let (near_read, near_write) = tokio::io::split(near);
    let (far_read, far_write) = tokio::io::split(far);
    tokio::spawn(delayed(near_read, far_write, ROUND_TRIP / 2, rate));
    tokio::spawn(delayed(far_read, near_write, ROUND_TRIP / 2, rate));
    RemoteSftpClient::from_stream("far", ours).await.unwrap()
}

/// `root/many/dN/fN`, 60 files of `size` bytes. Returns the paths under `root`.
fn many_files(root: &Path, size: usize) -> Vec<String> {
    let mut paths = Vec::new();
    for dir in 0..3 {
        fs::create_dir_all(root.join(format!("many/d{dir}"))).unwrap();
        for file in 0..20 {
            let path = format!("many/d{dir}/f{file}");
            fs::write(root.join(&path), numbered(size + dir * 20 + file)).unwrap();
            paths.push(path);
        }
    }
    paths
}

#[tokio::test(start_paused = true)]
async fn small_files_are_copied_several_at_once() {
    let b = Bench::new().await;
    let client = far_client(&b, f64::INFINITY).await;
    let trips = |since: tokio::time::Instant| since.elapsed().as_millis() / ROUND_TRIP.as_millis();
    let batch = |d| TransferBatch::new(d, Arc::default(), |_| {});

    let paths = many_files(&b.remote, 3000);
    let items = b.remote_items("many").await;
    let start = tokio::time::Instant::now();
    let down = batch(TransferDirection::Download);
    client.download(&items, &b.local, &down).await.unwrap();
    // One at a time: 60 times the 2 trips of a file.
    assert!(trips(start) <= 40, "download: {} trips", trips(start));
    let same = |path: &String| {
        fs::read(b.local.join(path)).unwrap() == fs::read(b.remote.join(path)).unwrap()
    };
    assert!(paths.iter().all(same));

    fs::remove_dir_all(b.remote.join("many")).unwrap();
    let items = crate::sftp::local::list_dir(&b.local, true, SftpSort::Name).unwrap();
    let start = tokio::time::Instant::now();
    let up = batch(TransferDirection::Upload);
    let dir = b.remote.to_str().unwrap();
    client.upload(&items[1..], dir, &up).await.unwrap();
    // One at a time: 60 times 6 trips.
    assert!(trips(start) <= 90, "upload: {} trips", trips(start));
    assert!(paths.iter().all(same));
    for dir in 0..3 {
        assert_eq!(names(&b.remote.join(format!("many/d{dir}"))).len(), 20);
    }
}

#[tokio::test(start_paused = true)]
async fn a_slow_link_stays_usable_while_small_files_are_copied() {
    let b = Bench::new().await;
    // 1 Mbit/s: a block takes a quarter of a second.
    let client = far_client(&b, 125_000.0).await;
    many_files(&b.remote, 100_000);
    let items = b.remote_items("many").await;
    let batch = TransferBatch::new(TransferDirection::Download, Arc::default(), |_| {});
    let dir = b.remote.to_str().unwrap();
    let look = async {
        let mut waits = Vec::new();
        for _ in 0..12 {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let start = tokio::time::Instant::now();
            client.list_dir(dir, true, SftpSort::Name).await.unwrap();
            waits.push(start.elapsed().as_secs_f32());
        }
        waits
    };
    tokio::select! {
        waits = look => {
            // Three round trips behind two blocks at most; behind eight, it would be six seconds.
            assert!(waits[1..].iter().all(|w| *w < 2.0), "{waits:?}");
            assert!(batch.copied().files > 20, "{:?}", batch.copied());
        }
        done = client.download(&items, &b.local, &batch) => panic!("over too soon: {done:?}"),
    }
}

#[tokio::test]
async fn an_error_lets_the_files_already_begun_finish() {
    for direction in [TransferDirection::Download, TransferDirection::Upload] {
        let b = Bench::new().await;
        let (from, to) = match direction {
            TransferDirection::Download => (&b.remote, &b.local),
            _ => (&b.local, &b.remote),
        };
        many_files(from, 3000);
        // A directory in place of a file.
        fs::create_dir_all(to.join("many/d1/f5")).unwrap();
        let batch = TransferBatch::new(direction, Arc::default(), |_| {});
        let res = match direction {
            TransferDirection::Download => b.download_batch("many", &batch).await,
            _ => b.upload_batch("many", &batch).await,
        };
        let err = format!("{:#}", res.unwrap_err());
        assert!(
            err.contains("f5") && err.contains("is a directory"),
            "{err}"
        );

        // What is there is complete, and nothing was begun long after the error.
        let mut copied = 0;
        for dir in ["many/d0", "many/d1", "many/d2"] {
            if !to.join(dir).exists() {
                continue;
            }
            for name in names(&to.join(dir)) {
                let path = to.join(dir).join(&name);
                if path.is_file() {
                    let source = from.join(dir).join(&name);
                    assert!(
                        fs::read(&path).unwrap() == fs::read(source).unwrap(),
                        "{name}"
                    );
                    copied += 1;
                }
            }
        }
        assert_eq!(copied, batch.copied().files);
        assert!(copied < 60, "{copied}");
    }
}

#[tokio::test]
async fn cancelling_several_files_leaves_nothing_half_copied() {
    for direction in [TransferDirection::Download, TransferDirection::Upload] {
        let b = Bench::new().await;
        let (from, to) = match direction {
            TransferDirection::Download => (&b.remote, &b.local),
            _ => (&b.local, &b.remote),
        };
        many_files(from, 100_000);
        let flag = Arc::new(AtomicBool::new(false));
        let batch = TransferBatch::new(direction, Arc::clone(&flag), move |p| {
            if p.copied.files == 7 {
                flag.store(true, Ordering::Relaxed);
            }
        });
        let res = match direction {
            TransferDirection::Download => b.download_batch("many", &batch).await,
            _ => b.upload_batch("many", &batch).await,
        };
        let err = res.unwrap_err();
        assert!(err.to_string().contains("cancelled"), "{err}");
        let mut there = 0;
        for dir in ["many/d0", "many/d1", "many/d2"] {
            if !to.join(dir).exists() {
                continue;
            }
            for name in names(&to.join(dir)) {
                let copy = fs::read(to.join(dir).join(&name)).unwrap();
                assert!(
                    copy == fs::read(from.join(dir).join(&name)).unwrap(),
                    "{name}"
                );
                there += 1;
            }
        }
        assert_eq!(there, batch.copied().files);
        assert!((7..20).contains(&there), "{there}");
    }
}

#[tokio::test]
async fn a_move_between_servers_removes_the_originals_at_the_end() {
    let (a, b) = (Bench::new().await, Bench::new().await);
    let paths = many_files(&a.remote, 3000);
    let items = a.remote_items("many").await;
    let run = async |batch: &TransferBatch| {
        let (src, dst) = (&a.client, &b.client);
        let dir = b.remote.to_str().unwrap();
        RemoteSftpClient::transfer_remote_to_remote(src, dst, &items, dir, true, batch).await
    };
    // `from_stream` gives both the same alias, which means the same host.
    assert_eq!(a.client.alias, b.client.alias);

    fs::create_dir_all(b.remote.join("many/d2/f19")).unwrap();
    let failing = TransferBatch::new(TransferDirection::RemoteLeftToRight, Arc::default(), |_| {});
    let err = format!("{:#}", run(&failing).await.unwrap_err());
    assert!(err.contains("f19"), "{err}");
    assert!(paths.iter().all(|path| a.remote.join(path).is_file()));

    fs::remove_dir(b.remote.join("many/d2/f19")).unwrap();
    let batch = TransferBatch::new(TransferDirection::RemoteLeftToRight, Arc::default(), |_| {});
    run(&batch).await.unwrap();
    assert!(!a.remote.join("many").exists());
    assert_eq!(batch.copied().files, 60);
    for (i, path) in paths.iter().enumerate() {
        assert!(
            fs::read(b.remote.join(path)).unwrap() == numbered(3000 + i),
            "{path}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn transfers_do_not_wait_for_each_block() {
    let b = Bench::new().await;
    let client = far_client(&b, f64::INFINITY).await;

    // 128 blocks.
    let content = numbered(4 * 1024 * 1024);
    fs::write(b.remote.join("dump"), &content).unwrap();
    let batch = |d| TransferBatch::new(d, Arc::default(), |_| {});
    let trips = |since: tokio::time::Instant| since.elapsed().as_millis() / ROUND_TRIP.as_millis();

    let start = tokio::time::Instant::now();
    client
        .download_file(
            &b.rpath("dump"),
            &b.local.join("dump"),
            &batch(TransferDirection::Download),
        )
        .await
        .unwrap();
    assert!(trips(start) <= 15, "download: {} trips", trips(start));
    assert!(fs::read(b.local.join("dump")).unwrap() == content);

    let start = tokio::time::Instant::now();
    client
        .upload_file(
            &b.local.join("dump"),
            &b.rpath("copy"),
            &batch(TransferDirection::Upload),
        )
        .await
        .unwrap();
    assert!(trips(start) <= 20, "upload: {} trips", trips(start));
    assert!(fs::read(b.remote.join("copy")).unwrap() == content);
}

#[tokio::test]
async fn reads_are_put_back_together_whatever_the_server_sends() {
    let b = Bench::new().await;
    let content = numbered(300_001);
    let path = b.rpath("log");
    fs::write(&path, &content).unwrap();
    for max_read in [0, 32 * 1024, 10_000] {
        b.faults.max_read.store(max_read, Ordering::Relaxed);
        let file = b.client.session.open(&path).await.unwrap();
        // The size may be unknown, or wrong when somebody writes to the file.
        for believed in [0, 1000, 300_001, 1_000_000] {
            let mut blocks = file.blocks(believed);
            let mut got = Vec::new();
            while let Some(block) = blocks.next().await.unwrap() {
                got.extend(block);
            }
            assert!(got == content, "{max_read} {believed}: {} bytes", got.len());
        }
        assert!(file.read_to_end().await.unwrap() == content);
        let read_at = async |start: u64, max| file.read_at(start, max).await.unwrap();
        assert!(read_at(5, 70_000).await == content[5..70_005]);
        assert!(read_at(300_000, 10).await == content[300_000..]);
        assert!(read_at(300_001, 10).await.is_empty());
        assert!(read_at(0, 0).await.is_empty());

        let preview = b.client.read_preview(&path, 1000).await.unwrap();
        assert!(preview.0 == content[..1000] && preview.1);
        let whole = b.client.read_preview(&path, 300_001).await.unwrap();
        assert!(whole.0 == content && !whole.1);
    }
}

#[tokio::test]
async fn git_is_only_asked_about_directories_that_may_be_in_a_repository() {
    let b = Bench::new().await;
    for dir in ["repo/.git", "repo/a/b", "worktree/c", "plain/d"] {
        fs::create_dir_all(b.remote.join(dir)).unwrap();
    }
    // In a linked worktree, and in a submodule, it is a file.
    fs::write(b.remote.join("worktree/.git"), "gitdir: elsewhere").unwrap();
    symlink(b.remote.join("repo/a"), b.remote.join("plain/link")).unwrap();
    for (dir, expected) in [
        ("repo", true),
        ("repo/a/b", true),
        ("repo/.git", true),
        ("worktree/c", true),
        ("plain/d", false),
        // What counts is where the directory really is.
        ("plain/link", true),
        // Gone meanwhile: there is no clear answer.
        ("missing", true),
    ] {
        let found = b.client.may_be_in_git_repo(&b.rpath(dir)).await;
        assert_eq!(found, expected, "{dir}");
    }
}

#[tokio::test]
async fn cancelled_download_leaves_the_destination_and_no_staging_file() {
    let b = Bench::new().await;
    put(&b.remote.join("dump.sql"), &"x".repeat(4 << 20), 0o644);
    put(&b.local.join("dump.sql"), "previous dump", 0o644);

    let err = b.download("dump.sql", true).await.unwrap_err();
    assert!(err.to_string().contains("cancelled"), "{err}");
    assert_eq!(
        fs::read(b.local.join("dump.sql")).unwrap(),
        b"previous dump"
    );
    assert_eq!(names(&b.local), ["dump.sql"]);
}

/// `tree/{a.txt,sub/b.txt}` with links to `tree` itself, to its own directory and to a sibling.
fn tree_with_loops(root: &Path) {
    fs::create_dir_all(root.join("tree/sub")).unwrap();
    put(&root.join("tree/a.txt"), "a", 0o644);
    put(&root.join("tree/sub/b.txt"), "b", 0o644);
    symlink(".", root.join("tree/here")).unwrap();
    symlink("../../tree", root.join("tree/sub/top")).unwrap();
    symlink("sub", root.join("tree/twin")).unwrap();
}

fn assert_tree_copied_once(root: &Path, mut skipped: Vec<String>) {
    let tree = root.join("tree");
    assert_eq!(names(&tree), ["a.txt", "sub", "twin"]);
    // A link to a directory that is not a parent is still followed.
    assert_eq!(names(&tree.join("twin")), ["b.txt"]);
    assert_eq!(names(&tree.join("sub")), ["b.txt"]);
    skipped.sort();
    let ends: Vec<bool> = ["tree/here", "tree/sub/top", "tree/twin/top"]
        .iter()
        .zip(&skipped)
        .map(|(end, path)| path.ends_with(end))
        .collect();
    assert_eq!(ends, [true; 3], "{skipped:?}");
    assert_eq!(skipped.len(), 3, "{skipped:?}");
}

#[tokio::test]
async fn links_back_to_a_parent_directory_are_left_out() {
    let b = Bench::new().await;
    tree_with_loops(&b.remote);
    let skipped = b.download("tree", false).await.unwrap();
    assert_tree_copied_once(&b.local, skipped);

    let b = Bench::new().await;
    tree_with_loops(&b.local);
    let skipped = b.upload("tree").await.unwrap();
    assert_tree_copied_once(&b.remote, skipped);
}

#[tokio::test]
async fn progress_covers_the_whole_tree() {
    for direction in [TransferDirection::Download, TransferDirection::Upload] {
        let b = Bench::new().await;
        let source = match direction {
            TransferDirection::Download => &b.remote,
            TransferDirection::Upload => &b.local,
            _ => unreachable!(),
        };
        tree_with_loops(source);
        put(&source.join("tree/big"), &"x".repeat(300_000), 0o644);
        symlink("big", source.join("tree/link")).unwrap();
        // a.txt, b.txt twice (`twin` is copied), big, and the file behind `link`.
        let all = FileTotal {
            files: 5,
            bytes: 600_003,
        };

        let (tx, mut rx) = mpsc::unbounded_channel::<TransferProgress>();
        let batch = TransferBatch::new(direction, Arc::default(), move |p| {
            let _ = tx.send(p);
        });
        match direction {
            TransferDirection::Download => {
                let items = b.remote_items("tree").await;
                assert_eq!(b.client.count_remote(&items).await.unwrap(), all);
                b.download_batch("tree", &batch).await.unwrap();
            }
            TransferDirection::Upload => {
                b.upload_batch("tree", &batch).await.unwrap();
            }
            _ => unreachable!(),
        }
        assert_eq!(batch.copied(), all);
        assert_eq!(batch.size.get(), Some(&TransferSize::Known(all)));

        // It only ever goes forward, from one file to the next.
        let mut last = (FileTotal::default(), 0.0);
        while let Ok(p) = rx.try_recv() {
            assert!(p.copied.files >= last.0.files && p.copied.bytes >= last.0.bytes);
            assert!(p.ratio() >= last.1, "{p:?}");
            last = (p.copied, p.ratio());
        }
        assert_eq!(last, (all, 1.0));
    }
}

#[tokio::test]
async fn the_size_of_plain_files_is_known_from_the_start() {
    let b = Bench::new().await;
    put(&b.remote.join("dump.sql"), &"x".repeat(100_000), 0o644);
    let (tx, mut rx) = mpsc::unbounded_channel::<TransferProgress>();
    let batch = TransferBatch::new(TransferDirection::Download, Arc::default(), move |p| {
        let _ = tx.send(p);
    });
    b.download_batch("dump.sql", &batch).await.unwrap();
    let first = rx.try_recv().unwrap();
    let size = FileTotal {
        files: 1,
        bytes: 100_000,
    };
    assert_eq!(
        (first.transferred, first.size),
        (0, TransferSize::Known(size))
    );
}

#[tokio::test]
async fn a_lost_connection_ends_the_request_in_flight() {
    let b = Bench::new().await;
    let (ours, mut near) = tokio::io::duplex(64 * 1024);
    let (mut far, theirs) = tokio::io::duplex(64 * 1024);
    russh_sftp::server::run(
        theirs,
        OpenSshLike {
            home: b.remote.clone(),
            faults: Arc::clone(&b.faults),
            nodes: HashMap::new(),
            next: 0,
        },
    )
    .await;
    let (freeze, frozen) = tokio::sync::oneshot::channel::<()>();
    let (cut, cut_rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        tokio::select! {
            _ = tokio::io::copy_bidirectional(&mut near, &mut far) => {}
            _ = frozen => {}
        }
        // The network is gone but `ssh` has not noticed yet: nothing moves, nothing closes.
        let _ = cut_rx.await;
        drop((near, far));
    });
    let client = RemoteSftpClient::from_stream("web", ours).await.unwrap();
    let dir = b.remote.to_str().unwrap().to_string();
    client.list_dir(&dir, true, SftpSort::Name).await.unwrap();
    assert!(client.is_connected());

    freeze.send(()).unwrap();
    let pending = tokio::spawn({
        let (client, dir) = (client.clone(), dir.clone());
        async move { client.list_dir(&dir, true, SftpSort::Name).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!pending.is_finished());

    cut.send(()).unwrap();
    let err = timeout(Duration::from_secs(3), pending)
        .await
        .expect("still waiting for a reply that cannot come")
        .unwrap()
        .unwrap_err();
    assert!(err.to_string().contains("'web' lost"), "{err}");
    assert!(!client.is_connected());

    // Later requests say the same, at once.
    let err = timeout(Duration::from_secs(1), client.mkdir("/x"))
        .await
        .unwrap()
        .unwrap_err();
    assert!(err.to_string().contains("'web' lost"), "{err}");
}

#[tokio::test]
async fn a_connection_lives_as_long_as_its_last_user() {
    let b = Bench::new().await;
    let link = b.client.link();
    let transfer = b.client.clone();
    drop(b.client);
    assert!(transfer.is_connected());
    transfer
        .list_dir(b.remote.to_str().unwrap(), true, SftpSort::Name)
        .await
        .unwrap();
    drop(transfer);
    timeout(Duration::from_secs(3), link.lost())
        .await
        .expect("the connection outlived every user");
}

#[tokio::test]
async fn dropped_download_removes_its_staging_file() {
    let b = Bench::new().await;
    put(&b.remote.join("dump.sql"), &"x".repeat(4 << 20), 0o644);
    let (tx, mut rx) = mpsc::unbounded_channel::<TransferProgress>();
    let ctx = TransferBatch::new(TransferDirection::Download, Arc::default(), move |p| {
        let _ = tx.send(p);
    });
    let (remote, local) = (b.rpath("dump.sql"), b.local.join("dump.sql"));

    tokio::select! {
        biased;
        () = async { while rx.recv().await.is_some_and(|p| p.transferred == 0) {} } => {}
        res = b.client.download_file(&remote, &local, &ctx) => panic!("not interrupted: {res:?}"),
    }
    assert!(names(&b.local).is_empty(), "{:?}", names(&b.local));
}

#[tokio::test]
async fn saving_an_edit_detects_concurrent_changes() {
    let b = Bench::new().await;
    let path = b.rpath("app.conf");
    let save = async |data: &[u8], baseline: Option<&[u8]>| {
        b.client.save_edit(&path, data, baseline, 1024).await
    };

    // A file that did not exist when the editor was opened.
    assert_eq!(b.client.read_for_edit(&path, 1024).await.unwrap(), None);
    assert_eq!(save(b"mine", None).await.unwrap(), EditSave::Saved);
    assert_eq!(
        save(b"mine again", None).await.unwrap(),
        EditSave::Conflict(Some(b"mine".to_vec()))
    );

    // Same length and possibly same timestamp: only the content tells.
    fs::write(b.remote.join("app.conf"), "them").unwrap();
    assert_eq!(
        save(b"edit", Some(b"mine")).await.unwrap(),
        EditSave::Conflict(Some(b"them".to_vec()))
    );
    assert_eq!(fs::read(b.remote.join("app.conf")).unwrap(), b"them");
    assert_eq!(save(b"edit", Some(b"them")).await.unwrap(), EditSave::Saved);

    fs::remove_file(b.remote.join("app.conf")).unwrap();
    assert_eq!(
        save(b"more", Some(b"edit")).await.unwrap(),
        EditSave::Conflict(None)
    );
    assert!(!b.remote.join("app.conf").exists());
}

#[test]
fn remote_and_local_temp_paths_live_in_destination_parent_dir() {
    let lp = local_temp_path_for(Path::new("/tmp/work/app.conf"));
    assert_eq!(lp.parent().unwrap(), Path::new("/tmp/work"));
    assert!(
        lp.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(".ethyr-dl-app.conf-")
    );

    let rp = remote_temp_path_for("/srv/app/config.yaml", "ul");
    assert!(rp.starts_with("/srv/app/.ethyr-ul-config.yaml-"));
    assert!(rp.ends_with(".tmp"));
}

#[tokio::test]
async fn download_refuses_path_traversal_entry_names() {
    let b = Bench::new().await;
    fs::write(b.remote.join("secret.txt"), "top-secret").unwrap();

    for bad_name in [
        "../escaped.txt",
        "../../etc/passwd",
        "/tmp/ethyr-absolute-escape.txt",
        "sub/nested.txt",
        "sub\\nested.txt",
        "..",
        ".",
        "",
    ] {
        let evil = FileEntry {
            name: bad_name.to_string(),
            path: b.rpath("secret.txt"),
            is_dir: false,
            is_symlink: false,
            is_parent: false,
            is_hidden_summary: false,
            size: 10,
            disk_usage: None,
            modified: None,
            mode: 0o644,
            permissions: "-rw-r--r--".into(),
        };
        let ctx = TransferBatch::new(TransferDirection::Download, Arc::default(), |_| {});
        let res = b.client.download(&[evil], &b.local, &ctx).await;
        assert!(
            res.is_err(),
            "expected path traversal '{bad_name}' to be rejected"
        );
    }
    assert!(
        !b.local.parent().unwrap().join("escaped.txt").exists(),
        "must not write outside local_dir"
    );
}

#[tokio::test]
async fn remote_to_remote_copy_and_move_same_and_cross_host_and_rename_no_overwrite() {
    let a = Bench::new().await;
    let b = Bench::new().await;

    // 1) R2: remote rename refuses to overwrite an existing destination file.
    fs::write(a.remote.join("src.txt"), "source-content").unwrap();
    fs::write(a.remote.join("dst.txt"), "precious-content").unwrap();
    let err = a
        .client
        .rename(&a.rpath("src.txt"), &a.rpath("dst.txt"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("already exists"), "{err}");
    assert_eq!(
        fs::read_to_string(a.remote.join("dst.txt")).unwrap(),
        "precious-content"
    );

    // 2) Same-host Remote A <-> Remote A: Copy directory + fast atomic Move file.
    fs::create_dir_all(a.remote.join("dir1/nested")).unwrap();
    fs::create_dir_all(a.remote.join("dir2")).unwrap();
    fs::write(a.remote.join("dir1/nested/app.conf"), "port=8080\n").unwrap();
    let dump = numbered(1_000_003);
    fs::write(a.remote.join("dir1/nested/dump"), &dump).unwrap();
    fs::write(a.remote.join("dir1/moveme.txt"), "move-payload").unwrap();

    let dir_entry = FileEntry {
        name: "nested".into(),
        path: a.rpath("dir1/nested"),
        is_dir: true,
        is_symlink: false,
        is_parent: false,
        is_hidden_summary: false,
        size: 0,
        disk_usage: None,
        modified: None,
        mode: 0o755,
        permissions: "drwxr-xr-x".into(),
    };
    let copy_ctx = TransferBatch::new(TransferDirection::RemoteLeftToRight, Arc::default(), |_| {});
    RemoteSftpClient::transfer_remote_to_remote(
        &a.client,
        &a.client,
        &[dir_entry],
        &a.rpath("dir2"),
        false,
        &copy_ctx,
    )
    .await
    .unwrap();
    assert_eq!(
        fs::read_to_string(a.remote.join("dir2/nested/app.conf")).unwrap(),
        "port=8080\n"
    );
    assert!(a.remote.join("dir1/nested/app.conf").exists());

    let move_entry = FileEntry {
        name: "moveme.txt".into(),
        path: a.rpath("dir1/moveme.txt"),
        is_dir: false,
        is_symlink: false,
        is_parent: false,
        is_hidden_summary: false,
        size: 12,
        disk_usage: None,
        modified: None,
        mode: 0o644,
        permissions: "-rw-r--r--".into(),
    };
    let move_ctx = TransferBatch::new(TransferDirection::RemoteLeftToRight, Arc::default(), |_| {});
    RemoteSftpClient::transfer_remote_to_remote(
        &a.client,
        &a.client,
        &[move_entry],
        &a.rpath("dir2"),
        true,
        &move_ctx,
    )
    .await
    .unwrap();
    assert!(!a.remote.join("dir1/moveme.txt").exists());
    assert_eq!(
        fs::read_to_string(a.remote.join("dir2/moveme.txt")).unwrap(),
        "move-payload"
    );

    // 3) Cross-host Remote A -> Remote B: Move directory tree server-to-server.
    fs::create_dir_all(b.remote.join("incoming")).unwrap();
    let cross_entry = FileEntry {
        name: "nested".into(),
        path: a.rpath("dir2/nested"),
        is_dir: true,
        is_symlink: false,
        is_parent: false,
        is_hidden_summary: false,
        size: 0,
        disk_usage: None,
        modified: None,
        mode: 0o755,
        permissions: "drwxr-xr-x".into(),
    };
    let cross_ctx =
        TransferBatch::new(TransferDirection::RemoteLeftToRight, Arc::default(), |_| {});
    RemoteSftpClient::transfer_remote_to_remote(
        &a.client,
        &b.client,
        &[cross_entry],
        &b.rpath("incoming"),
        true,
        &cross_ctx,
    )
    .await
    .unwrap();
    assert_eq!(
        fs::read_to_string(b.remote.join("incoming/nested/app.conf")).unwrap(),
        "port=8080\n"
    );
    assert!(fs::read(b.remote.join("incoming/nested/dump")).unwrap() == dump);
    assert!(
        !a.remote.join("dir2/nested").exists(),
        "source directory on host A must be removed after cross-host move"
    );
}

#[test]
fn parse_du_output_and_chunking_handle_posix_kb_spaces_and_large_lists() {
    let raw = "4\t/srv/empty\n1024\t/srv/my logs\n  512 /srv/space_sep\nbogus line\n";
    let parsed = parse_du_output(raw);
    assert_eq!(
        parsed,
        vec![
            ("/srv/empty".to_string(), 4 * 1024),
            ("/srv/my logs".to_string(), 1024 * 1024),
            ("/srv/space_sep".to_string(), 512 * 1024),
        ]
    );

    let small = vec!["/a".to_string(), "/b".to_string()];
    assert_eq!(chunk_paths_for_du(&small).len(), 1);

    let huge: Vec<String> = (0..500)
        .map(|i| format!("/var/lib/very_long_directory_name_prefix/item_{i:04}"))
        .collect();
    let chunks = chunk_paths_for_du(&huge);
    assert!(chunks.len() > 1, "large path list should be chunked");
    let flattened: Vec<String> = chunks.into_iter().flatten().collect();
    assert_eq!(flattened, huge);
}

#[tokio::test]
async fn a_move_waits_for_the_disk_before_the_originals_are_removed() {
    let b = Bench::with(Faults {
        offers_fsync: true.into(),
        ..Faults::default()
    })
    .await;
    fs::create_dir(b.local.join("photos")).unwrap();
    for i in 0..5 {
        fs::write(b.local.join(format!("photos/{i}")), "x").unwrap();
    }
    for (moving, synced) in [(false, 0), (true, 5)] {
        let batch = TransferBatch::new(TransferDirection::Upload, Arc::default(), |_| {});
        b.faults.fsyncs.store(0, Ordering::Relaxed);
        b.upload_batch("photos", &batch.moving(moving))
            .await
            .unwrap();
        assert_eq!(b.faults.fsyncs.load(Ordering::Relaxed), synced);
    }

    let to = b.remote.join("elsewhere");
    fs::create_dir(&to).unwrap();
    // The fast path of a move within a host renames: there is nothing to copy.
    let batch = TransferBatch::new(TransferDirection::RemoteLeftToRight, Arc::default(), |_| {});
    b.faults.fsyncs.store(0, Ordering::Relaxed);
    let items = b.remote_items("photos").await;
    RemoteSftpClient::transfer_remote_to_remote(
        &b.client,
        &b.client,
        &items,
        to.to_str().unwrap(),
        false,
        &batch.moving(true),
    )
    .await
    .unwrap();
    assert_eq!(b.faults.fsyncs.load(Ordering::Relaxed), 5);
}

fn local_shell(script: String) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new("sh");
    cmd.arg("-c").arg(script);
    cmd
}

#[tokio::test]
async fn remote_sizes_are_those_of_each_directory_on_its_own() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = |name: &str| tmp.path().join(name).display().to_string();
    for name in ["it's one", "two", "two/inside", "new\nline"] {
        fs::create_dir(dir(name)).unwrap();
    }
    fs::write(dir("it's one/f"), vec![1u8; 300 * 1024]).unwrap();
    fs::hard_link(dir("it's one/f"), dir("two/inside/f")).unwrap();
    let paths = ["it's one", "gone", "two", "two/inside", "new\nline"].map(dir);

    let mut sizes = Vec::new();
    measure_dirs(
        |paths| local_shell(du_command(paths)),
        Duration::from_secs(20),
        &paths,
        |path, size| sizes.push((path.to_string(), size)),
    )
    .await
    .unwrap();
    let never = AtomicBool::new(false);
    let expected = paths.map(|path| {
        let size = crate::sftp::local::dir_size(Path::new(&path), &never).ok();
        (path, size)
    });
    assert_eq!(sizes, expected);
}

#[tokio::test]
async fn a_remote_directory_too_long_to_count_does_not_hide_the_others() {
    let paths = ["/a", "/slow", "/b"].map(String::from);
    let mut sizes = Vec::new();
    let result = measure_dirs(
        |paths| {
            let du = paths.iter().map(|path| match path.as_str() {
                "/slow" => "exec sleep 60; ".to_string(),
                _ => format!("echo '4 {path}'; echo {DU_DONE}; "),
            });
            local_shell(du.collect())
        },
        Duration::from_millis(500),
        &paths,
        |path, size| sizes.push((path.to_string(), size)),
    )
    .await;
    assert!(result.unwrap_err().contains("/slow"));
    let [a, slow, b] = paths;
    assert_eq!(sizes, [(a, Some(4096)), (slow, None), (b, Some(4096))]);

    // What `ssh` says when it cannot connect.
    let result = measure_dirs(
        |_| local_shell("echo >&2; echo 'Permission denied' >&2; exit 255".into()),
        Duration::from_secs(20),
        &["/a".to_string()],
        |_, _| panic!("nothing was measured"),
    )
    .await;
    assert_eq!(result.unwrap_err(), "Permission denied");
}
