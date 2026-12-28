# Images for the animated README demo; see scripts/demo/record.sh.
# Base images are pinned by digest: update them deliberately.

FROM debian:stable-slim@sha256:fbfb4059d2127120aa05b6e6064523d2102552f0cf0026ddf0701c12f1f8f3e0 AS base
RUN apt-get update \
 && apt-get install -y --no-install-recommends git openssh-client openssh-server \
 && rm -rf /var/lib/apt/lists/* \
 && mkdir -p /run/sshd /keys \
 && ssh-keygen -q -t ed25519 -N '' -C demo -f /keys/id_ed25519

# A server: OpenSSH, Git and a project. Nothing of ethyr is installed there.
FROM base AS server
RUN useradd --create-home --shell /bin/bash deploy \
 && install -d -o deploy -g deploy -m 700 /home/deploy/.ssh \
 && install -d -o deploy -g deploy /srv \
 && install -o deploy -g deploy -m 600 /keys/id_ed25519.pub /home/deploy/.ssh/authorized_keys
COPY project.sh /usr/local/bin/
CMD ["/usr/sbin/sshd", "-D", "-e"]

# The laptop, which is also the recorder: VHS (with ttyd and ffmpeg), and tmux
# to press the keys and show what each of them does.
FROM ghcr.io/charmbracelet/vhs:v0.12.1@sha256:ea49a6a1c529be83153e88321892b5585964418f0b9055e8c1e0d732194234a3 AS laptop
RUN apt-get update \
 && apt-get install -y --no-install-recommends git openssh-client tmux \
 && rm -rf /var/lib/apt/lists/*
ENV LANG=C.UTF-8
COPY --from=base /keys/id_ed25519 /root/.ssh/id_ed25519
COPY ssh-config /root/.ssh/config
COPY bashrc tmux.conf hero.tape session.sh drive.sh /demo/
ENTRYPOINT ["/demo/session.sh"]
