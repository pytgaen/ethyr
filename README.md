# ethyr

Un gestionnaire **SSH + explorateur SFTP dual-pane + gestionnaire de tunnels** en pur TUI Rust — inspiré par `lazyssh` et `termscp`, construit nativement sur `~/.ssh/config`.

## Fonctionnalités

- **Dashboard SSH (`[1] Hosts`)** :
  - Lecture et édition **non destructive** de `~/.ssh/config` (commentaires, directives inconnues et `Host *` préservés, sauvegarde automatique horodatée dans `.ethyr-backups/`).
  - Support des directives `Include` en lecture.
  - **Découverte Tailscale & Tailscale SSH** : interroge `tailscale status --json` en arrière-plan, fusionne les nœuds du tailnet sans doublons avec `~/.ssh/config`, affiche statut live (`ts:on`/`ts:off`), IP `100.x`, MagicDNS, OS, tags ACL (`tailscale`, `ts-ssh`, …) et permet d’importer un nœud dans `~/.ssh/config` via `e`.
  - Fuzzy search (`/`), filtres par tags (`# tags: prod, db`), favoris épinglés (`*`), tri par alias / récent / latence (`o`), ping asynchrone (`p` / `P`).
  - Handoff vers le binaire `ssh` natif (`Enter`) pour une compatibilité 100 % PTY, couleurs, `tmux`, `ProxyJump`, `ControlMaster` et clés FIDO2.
  - **Copie de clé SSH** (`c`) : sélection parmi les clés publiques `~/.ssh/*.pub` (ou génération d’une nouvelle clé `ed25519` avec `g`), exécution interactive de `ssh-copy-id`, et mise à jour optionnelle de `IdentityFile` dans `~/.ssh/config` (avec sauvegarde).
  - **Télémétrie live** (`i`) : affiche Kernel, Uptime, Load/cores, RAM, Disque `/` (avec jauges) et sessions `tmux` actives directement dans l’Inspecteur.
  - **Sessions persistantes & multi-panes** :
    - **`A`** : attach intelligent — session distante `main` sur l’hôte sélectionné, ou **multi-panes synchronisé** si ≥ 2 hôtes sont marqués (`m`) ou filtrés par tag (`g`).
    - **`S`** : modale **Remote Sessions** (lister, attach, créer, renommer, kill, quick-attach `main`).
    - **`w`** / **`|`** (si dans `$TMUX`) : ouvrir un hôte dans une nouvelle fenêtre ou un split vertical (aussi dispo avec `|` dans `[2] SFTP`).
  - **Multi-sélection d’hôtes** (`m`) pour exécuter un snippet sur plusieurs serveurs d’un coup (`x` ou onglet `4`).
- **Explorateur SFTP dual-pane (`[2] SFTP`)** :
  - Transport via `ssh -T <host> -s sftp` + protocole SFTP Rust (`russh-sftp`) : hérite automatiquement de toute ta config OpenSSH (`ProxyJump`, `ProxyCommand`, `ssh-agent`, `ControlMaster`).
  - **Multi-sélection** (`m` marquer, `a` tout sélectionner) pour les transferts et suppressions par lots.
  - **Filtre fuzzy** par panneau (`/`), **saut de chemin direct** (`g` avec support `~`), et **tri** (`o` : Nom / Taille / Date de modif).
  - Transferts bidirectionnels fichiers & dossiers avec **barre de progression temps réel (débit MB/s, ETA, lot `[i/N]`)** et **annulation** (`Ctrl+x`).
  - **Aperçu rapide** (`v`, plafonné à 64 Kio avec numéros de ligne ou dump hexa pour les binaires, touche `e` pour basculer dans `$EDITOR`).
  - **Édition rapide** dans `$VISUAL` / `$EDITOR` (`e`) avec ré-upload automatique uniquement si le fichier a été modifié.
  - **`chmod` octal** (`M`), création de dossier (`n`), renommage (`R`), suppression récursive avec confirmation (`d`), affichage des fichiers cachés (`.`).
  - **Diff & Sync (`D` / `S`)** : compare Local ↔ Distant (`+` uniquement ici, `▲` plus récent, `▼` plus ancien, `≠` taille différente) et synchronise un dossier via `rsync` (`--dry-run`, `--delete`, inversion de direction).
- **Gestionnaire de tunnels (`[3] Tunnels`)** :
  - Liste les `LocalForward`, `RemoteForward` et `DynamicForward` de `~/.ssh/config` + tunnels ad-hoc.
  - Démarrage / arrêt (`Enter` / `Space`), création avec persistance optionnelle dans `~/.ssh/config` (`a`), arrêt global (`X`), nettoyage automatique des processus à la fermeture.
- **Snippets & exécution multi-hôtes (`[4] Snippets`)** :
  - Bibliothèque persistée dans `~/.config/ethyr/snippets.json` (presets inclus, CRUD `a`/`e`/`d`).
  - Exécution parallèle sur l’hôte sélectionné, les hôtes marqués (`m`), ou tous les hôtes visibles (ex. après filtre par tag `prod` / `tailscale`) avec sorties agrégées et défilement.

## CLI rapide

```bash
ethyr                                # Ouvre la TUI complète (clavier + souris)
ethyr ssh [user@]prod                # Connexion SSH directe si 1 match (ou `-l <user>`)
ethyr sftp [user@]prod               # Ouvre directement le dual-pane SFTP sur `prod`
ethyr attach [user@]prod             # Attache/crée la session distante `main` (-s <nom>, --ls, -w, --split)
ethyr attach prod-1 prod-2           # Cluster multi-panes synchronisé (--no-sync pour désactiver)
ethyr attach --tag prod -l root      # Cluster multi-panes sur tous les hôtes du tag `prod` en tant que `root`
ethyr run --tag prod -- df -h        # Exécution parallèle en CLI sur un tag (`--json`, `-c`, `-l`)
ethyr run prod-1 prod-2 -- uptime    # Exécution parallèle sur plusieurs hôtes avec routage auto
ethyr host-validate                  # Audit complet (connectivité, known_hosts, auth) (`-i`, `--accept-new`, `--only-issues`, `--json`)
ethyr ls [--tag prod] [--json]       # Inventaire `~/.ssh/config` + Tailscale (`--names`, `--tags`, `--no-tailscale`)
ethyr completions bash|zsh|fish      # Complétion shell dynamique (commandes, flags, alias SSH/Tailscale et tags)
ethyr --route ts-first ssh prod      # Force ou ordonne le routage (`lan-first|ts-first|config|tailscale`)
ethyr --host-key ask run s1 -- id    # Politique fingerprint (`accept-new` par défaut ou `ask`, aussi via `K` en TUI ou `~/.config/ethyr/state.json`)
ethyr --theme tokyo-night            # Choisir un thème (`catppuccin|tokyo-night|gruvbox|nord|dracula`, aussi via `T` en TUI)
ethyr -F /autre/config               # Utilise un fichier SSH config alternatif
```

## Développement (avec `mise`)

```bash
mise install
mise run dev        # Lancer ethyr
mise run check      # Type-check
mise run test       # Tests unitaires
mise run lint       # rustfmt + clippy (-D warnings)
mise run build      # Binaire release
mise run install    # Installer `ethyr` dans ~/.cargo/bin
```

### Auto-complétion shell dynamique

```bash
# Bash (~/.bashrc)
eval "$(ethyr completions bash)"

# Zsh (~/.zshrc)
eval "$(ethyr completions zsh)"

# Fish (~/.config/fish/config.fish)
ethyr completions fish | source
```

Tu peux aussi pointer vers un fichier de config SSH dédié pour tester sans toucher à `~/.ssh/config` :

```bash
cargo run -- -F /chemin/vers/ssh_config
```
