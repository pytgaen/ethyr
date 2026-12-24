# ethyr

Un centre de contrôle **SSH, explorateur de fichiers / SFTP adaptatif, mini-éditeur intégré, tunnels & snippets** en pur TUI/CLI Rust — construit nativement sur `~/.ssh/config` et Tailscale.

## Fonctionnalités

### Productivité & Navigation globale
- **Palette de commandes (`Ctrl+P`)** : recherche approximative sur toutes les actions (libellés, mots-clés, catégories), historique des actions de la session, affichage du raccourci effectif et de la cible active, blocage des actions indisponibles et protection contre les changements de cible pendant un refresh.
- **Historique des connexions (`Ctrl+R`)** : enregistre les connexions SSH, SFTP et tmux dans `~/.config/ethyr/history.json` (sans commandes ni secrets), filtrable, reconnexion exacte par alias (`Enter`), ouverture SFTP directe (`f`), suppression (`d`) et effacement confirmé (`X`).
- **Fenêtre Settings interactive (`,` ou Palette `Ctrl+P` → `Open Settings & Keybindings`)** :
  - Liste toutes les options (`General`, `Hosts`, `SSH`, `Tailscale`, `Files / SFTP`, `Security`, `History`, `Keybindings`) avec filtre `/` instantané, valeur par défaut, valeurs possibles et badge de provenance (`default` / `custom` / `cli` / `state`).
  - Manipulation directe : `←`/`→`/`Space` bascule booléens et listes de choix en direct (thème à chaud), `Enter` édite texte/nombres/tags/raccourcis avec validation immédiate (collisions de touches bloquées), `Bksp`/`r` remet par défaut, `E` ouvre le `config.toml` brut.
  - N'écrit dans `~/.config/ethyr/config.toml` **que les surcharges différentes du défaut** (priorité : CLI > hôte > `config.toml` > `state.json` > défauts).
  - Commandes CLI : `ethyr setup config init | edit | show | validate`.
- **Interface adaptative & Inspecteur repliable (`I`)** :
  - `< 80` colonnes : 1 panneau SFTP visible à la fois (`Tab` alterne Local / Distant) et Inspecteur masqué automatiquement.
  - `80–99` / `100–139` / `140+` colonnes : adaptation progressive des colonnes et de l'Inspecteur.
  - 5 thèmes (`Catppuccin`, `Tokyo Night`, `Gruvbox`, `Nord`, `Dracula`) via `T`, `--theme` ou `config.toml`.

### Dashboard SSH (`[1] Hosts`)
- Lecture et édition **non destructive** de `~/.ssh/config` (commentaires, directives inconnues et `Host *` préservés, sauvegarde atomique `0600` et backup horodaté dans `.ethyr-backups/`).
- Support des directives `Include` en lecture, regroupement par hôte ou convention `<group>--<profile>` (`G`), et masquage des forges Git (`H`).
- **Répertoire de démarrage par hôte (`# dir: /srv/application`)** : appliqué à `Enter`/`ethyr ssh`, `f`/`ethyr file open`, et à la création de session `tmux` (`A`/`ethyr session attach`) tout en préservant les sessions existantes et `RemoteCommand`.
- **Découverte Tailscale & routage intelligent** : fusion sans doublons avec `~/.ssh/config`, routage LAN ↔ Tailscale configurable (`L` global, `R` par hôte : `lan-first`, `ts-first`, `config`, `tailscale`).
- Recherche préfixée (`/` : `tag:`, `user:`, `host:`, `ts:on|off|yes|no`), filtres par tags (`g`), épinglage (`*`), tri alias / récent / latence (`o`), ping asynchrone (`p` / `P`), télémétrie live (`i`), copie de clé SSH (`c`), édition brute de `~/.ssh/config` (`C`).
- **Handoff natif via `exec(2)`** sur SSH (`Enter`) et Attach (`A` / `S`) : `ethyr` quitte proprement et laisse la place à `ssh`/`tmux` sans rester résident en mémoire.
- **Diagnostic des clés d'hôte** : en cas de clé modifiée, interrompt la connexion, affiche cible, port, fichier `known_hosts`, ligne et empreinte `SHA256`, exige une vérification hors-bande déclarée et sauvegarde `known_hosts` avant de retirer uniquement l'entrée identifiée.

### Explorateur de fichiers & SFTP (`[2] Files`) + Mini-éditeur intégré
- **Adaptatif** : panneau local **100 % largeur** hors connexion, bascule automatiquement en **dual-pane local ↔ distant** dès qu'un hôte est connecté (`f` depuis Hosts ou `ethyr file open <host>`), déconnexion avec `x`.
- **Favoris SFTP & locaux (`b` / `Ctrl+B`)** : persistés dans `~/.config/ethyr/bookmarks.json` sur 3 portées (Local, Distant par alias, Distant global), recherche fuzzy, ajout (`a`), édition (`e`), suppression confirmée (`d`) et édition guidée si un chemin devient inaccessible.
- **Authentification SFTP interactive (ControlMaster)** : si la connexion SFTP non interactive échoue sur un refus d'authentification (mot de passe, passphrase, 2FA), propose une authentification OpenSSH interactive dans un socket privé `0700` géré uniquement par Ethyr.
- **Mini-éditeur pur Rust intégré (`e` / `ethyr file edit`)** : coloration syntaxique (`SSH`, `YAML`, `TOML`, `JSON`, `INI`, `SH`, `CONF`), sélection souris/clavier, copier/couper/coller (OSC 52 + presse-papiers système), recherche & remplacement (`Ctrl+f` / `Ctrl+h`), undo/redo 100 niveaux, commentaire (`Ctrl+/`), word-wrap (`Alt+z`), sauvegarde atomique, bandeau `⚠ PROD` pour les hôtes protégés. Éditeur externe `$VISUAL`/`$EDITOR` toujours accessible avec `E`.
- Transferts atomiques avec garde d'écrasement (toujours active sur les hôtes protégés `prod`/`production`/`critical`), création de fichier (`n`) et dossier (`N`), renommage (`R`), suppression (`d`), `chmod` (`M`), Diff (`D`) et Rsync (`S`).

### Tunnels (`[3] Tunnels`) & Snippets (`[4] Snippets`)
- Tunnels `LocalForward` / `RemoteForward` / `DynamicForward` isolés par fichier temporaire OpenSSH sanitisé (`Enter`/`Space` toggle, `a` créer, `d` supprimer, `X` tout arrêter).
- Snippets persistés dans `~/.config/ethyr/snippets.json` avec exécution parallèle sur hôte sélectionné, hôtes marqués (`m`) ou hôtes visibles.

## CLI rapide

```bash
ethyr                                           # Ouvre la TUI complète (clavier + souris)
ethyr ssh [user@]prod                           # Connexion SSH directe (exec, applique # dir:)
ethyr run --tag prod -- df -h                   # Exécution parallèle sur un tag (`--json`, `-c`, `-l`)

ethyr host ls [--tag prod] [--json]             # Inventaire SSH + Tailscale (`--names`, `--no-tailscale`)
ethyr host tags [--json]                        # Liste des tags uniques (`--no-tailscale`)
ethyr host validate                             # Audit connectivité, known_hosts, auth (`-i`, `--accept-new`, `--json`)

ethyr file open [chemin | [user@]host[:dir]]    # Explorateur local plein écran ou dual-pane SFTP
ethyr file edit <chemin | [user@]host:/path>    # Mini-éditeur plein écran (local ou distant SFTP)

ethyr session attach [user@]prod                # Attache/crée la session tmux (`-s`, `-w`, `--split`)
ethyr session ls [user@]prod                    # Liste les sessions tmux actives sur un hôte
ethyr session cluster prod-1 prod-2             # Cluster tmux multi-panes synchronisé (`--tag`, `--no-sync`)

ethyr setup config init|edit|show|validate      # Gestion & validation hors-ligne de ~/.config/ethyr/config.toml
ethyr setup completion bash|zsh|fish            # Complétion shell dynamique
ethyr doctor [--json]                           # Diagnostic local hors-ligne (config, OpenSSH, outils)

ethyr --route ts-first ssh prod                 # Routage (`lan-first|ts-first|config|tailscale`)
ethyr --host-key ask run s1 -- id               # Politique host key (`accept-new|ask`)
ethyr --theme tokyo-night                       # Thème (`catppuccin|tokyo-night|gruvbox|nord|dracula`)
ethyr -F /autre/config                          # Fichier SSH config alternatif
```

## Configuration (`~/.config/ethyr/config.toml`)

Appuie sur **`,`** dans la TUI (ou `Ctrl+P` → `Settings`) pour parcourir et modifier toutes les options et raccourcis interactivement : `ethyr` n'écrit dans `config.toml` que tes surcharges non-défaut. En CLI, `ethyr setup config show` affiche toutes les valeurs actives et leur provenance.

```toml
[general]
theme = "tokyo-night"     # catppuccin | tokyo-night | gruvbox | nord | dracula
editor = "nvim"           # éditeur externe pour 'E' et `ethyr setup config edit` (fallback: $VISUAL -> $EDITOR -> vi)
confirm_quit = false

[hosts]
sort = "recent"           # alias | recent | latency
group_by_host = true
hide_git = false
show_inspector = true     # repliable à chaud avec 'I'

[ssh]
host_key_policy = "accept-new"  # accept-new | ask
route = "lan-first"             # lan-first | ts-first | config | tailscale
default_session = "main"

[sftp]
confirm_overwrite = true
interactive_auth = true
control_persist_seconds = 300

[security]
prod_guard = true
protected_tags = ["prod", "production", "critical"]

[history]
enabled = true
max_entries = 500

[keybindings.global]
command_palette = "ctrl+p"
history = "ctrl+r"
config = ","
```

## Développement (avec `mise`)

```bash
mise install
mise run dev        # Lancer ethyr
mise run check      # Type-check
mise run test       # Tests unitaires
mise run lint       # rustfmt + clippy (-D warnings)
mise run build      # Binaire release
mise run install    # Installation atomique dans ~/.cargo/bin/ethyr
```

### Auto-complétion shell dynamique

```bash
# Bash (~/.bashrc)
eval "$(ethyr setup completion bash)"

# Zsh (~/.zshrc)
eval "$(ethyr setup completion zsh)"

# Fish (~/.config/fish/config.fish)
ethyr setup completion fish | source
```
