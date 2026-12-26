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
- Lecture et édition **non destructive** de `~/.ssh/config` (commentaires, directives inconnues, `Host *` et encodage préservés, y compris Latin-1, sauvegarde atomique `0600` et backup horodaté dans `.ethyr-backups/`).
- Support des directives `Include` en lecture, regroupement par hôte ou convention `<group>--<profile>` (`G`), et masquage des forges Git (`H`).
- **Répertoire de démarrage par hôte (`# dir: /srv/application`)** : appliqué à `Enter`/`ethyr ssh`, `f`/`ethyr file open`, et à la création de session `tmux` (`A`/`ethyr session attach`) tout en préservant les sessions existantes et `RemoteCommand`.
- **Découverte Tailscale & routage intelligent** : fusion sans doublons avec `~/.ssh/config`, routage LAN ↔ Tailscale configurable (`L` global, `R` par hôte : `lan-first`, `ts-first`, `config`, `tailscale`).
- Recherche préfixée (`/` : `tag:`, `user:`, `host:`, `ts:on|off|yes|no`), filtres par tags (`g`), épinglage (`*`), tri alias / récent / latence (`o`), ping asynchrone (`p` / `P`), télémétrie live (`i`), copie de clé SSH (`c`), édition brute de `~/.ssh/config` (`C`).
- **Handoff natif via `exec(2)`** sur SSH (`Enter` / `s`) et Attach (`A` / `S`) : `ethyr` quitte proprement et laisse la place à `ssh`/`tmux` sans rester résident en mémoire. Il attend au contraire la fin de la session et réaffiche la TUI si des tunnels ou un transfert sont actifs, ou toujours avec `ssh.return_to_tui = true`.
- **Confirmations** : `Enter` ne confirme jamais une suppression (`y`), et une suppression, un écrasement ou un Rsync vers un hôte protégé demande de taper son alias.
- **Diagnostic des clés d'hôte** : en cas de clé modifiée, interrompt la connexion, affiche cible, port, fichier `known_hosts`, ligne et empreinte `SHA256`, exige une vérification hors-bande déclarée et sauvegarde `known_hosts` avant de retirer uniquement l'entrée identifiée.

### Explorateur de fichiers & SFTP (`[2] Files`) + Mini-éditeur intégré
- **Adaptatif & dual-pane local (`p`)** : panneau local **100 % largeur** hors connexion, bascule en **dual-pane local ↔ local** à la demande avec `p` (ou par défaut via `sftp.local_dual_pane = true` : copie `c`/`u`, déplacement `m`, Diff dossiers `D`, Diff contenu `F` et Rsync local `y`), et bascule automatiquement en **dual-pane local ↔ distant** dès qu'un hôte est connecté (`f` depuis Hosts ou `ethyr file open <host>`), déconnexion avec `x`. Actions "Commander" & "Broot" : égaliser les panneaux (`=`), inverser gauche ↔ droite (`Ctrl+u` en local), copier le chemin complet (`Y`), navigation `g` avec texte pré-sélectionné (*fast erase*, `→` pour compléter, `Tab` auto-complétion locale), sélection par motif (`+` glob, `-` décocher, `*` inverser), **filtre `/` fuzzy trié par score** avec préfixes (`d:`, `f:`, `g:` Git-dirty, `>10M`, `<500K`, `!excl`), **Staging Area multi-dossiers** (`t` / `Ctrl+t` avec copie de contexte IA `@` `@refs`, `A` bundle Markdown + estimation tokens, `g` `git diff HEAD`), **Whale Spotting** (`w` : barres visuelles d'occupation disque + tri `Size ↓` incluant les dossiers), et **`Alt+Enter`** pour quitter et `cd` dans le dossier courant avec `ety` (`ethyr setup shell bash|zsh|fish`).
- **Git Control Tower & Radar Git (`G` dans `[2] Files`, local & distant SSH)** : badge de branche/ahead-behind/dirty/worktrees/tag dans l'en-tête du panneau, marqueurs `M`/`A`/`?`/`D`/`•` sur les fichiers, diff `HEAD` direct avec `F`, et tour de contrôle complète sur 5 vues (`[1] Graph` avec badges `[wt:…]`, `[2] Branches` checkout/delete, `[3] Worktrees` saut `Enter` / comparaison Dual-Pane `=` / suppression `d`, `[4] Tags/CP` avec **Checkpoints** non destructifs `K` + restauration `R`, `[5] Dirty` AI Review avec alertes `⚠ SENSITIVE`, stage/revert et panelization `p`), ainsi que la **comparaison libre `b` Base ↔ Cible** (`tag..tag`, `main..branch`, `checkpoint..HEAD`) branchée sur le diff viewer `F`.
- **Actions sur fichiers & Snippets unifiés (`!` dans `[2] Files` & `[4] Snippets`)** : même catalogue `~/.config/ethyr/snippets.json` pour les commandes SSH multi-hôtes (`Host`) et les actions sur fichiers locaux/distants (`File` / `Any`, avec placeholders auto-quotés `{path}`, `{name}`, `{stem}`, `{dir}`, `{other_dir}`, `{files}`, filtre d'extensions optionnel, presets d'archives/SHA-256/TLS, commandes ad-hoc `!cmd`, et sortie scrollable).
- **Favoris SFTP & locaux (`b` / `Ctrl+B`)** : persistés dans `~/.config/ethyr/bookmarks.json` sur 3 portées (Local, Distant par alias, Distant global), recherche fuzzy, ajout (`a`), édition (`e`), suppression confirmée (`d`) et édition guidée si un chemin devient inaccessible.
- **Authentification SFTP interactive (ControlMaster)** : si la connexion SFTP non interactive échoue sur un refus d'authentification (mot de passe, passphrase, 2FA), propose une authentification OpenSSH interactive dans un socket privé `0700` géré uniquement par Ethyr.
- **Aperçu (`v`), Diff de contenu (`F`), Taille de dossiers (`S`) & Recherche récursive / Panelization (`f`)** :
  - **Aperçu (`v`)** avec coloration syntaxique, recherche inline (`/` + `n`/`N`), bascule manuelle Texte/Hex (`h`) et mode **Follow (`f` = `tail -f`)** en local comme en SFTP.
  - **Calcul de taille de dossiers (`S` / `du`)** asynchrone à la demande (local natif & SSH `du` en distant, annulable avec `Ctrl+x`).
  - **Diff de contenu entre 2 fichiers (`F`)** en vue unifiée ou côte-à-côte (`s`), contexte compact/complet (`c`) et navigation par hunk (`n`/`N`).
  - **Recherche récursive / Panelization (`f`)** par glob de nom et/ou contenu (grep) en local et en distant : affiche les résultats directement dans le panneau actif (`Enter` saute au dossier parent, `Esc` quitte la panelization).
- **Mini-éditeur pur Rust intégré (`e` / `ethyr file edit`)** : coloration syntaxique (`SSH`, `YAML`, `TOML`, `JSON`, `INI`, `SH`, `CONF`, `MD`, `SQL`, `PY`, `RS`, `JS/TS`, `GO`, `C/C++`, `XML/HTML`, `Dockerfile`), validation syntaxique live (`JSON`, `TOML`, `YAML`, `SSH config`) avec marqueur gouttière `✗` et saut à l'erreur (`Alt+e`), formatage JSON (`Alt+f` pretty / `Alt+m` minify), surlignage des parenthèses appariées `()[]{}`, sélection souris/clavier, copier/couper/coller (OSC 52 + presse-papiers système), recherche & remplacement (`Ctrl+f` / `Ctrl+h`) avec compteur `[i/N]`, sensibilité à la casse (`Alt+c`), mot entier (`Alt+w`), occurrence précédente (`Shift+Enter`/`Alt+p`) et tout remplacer (`Ctrl+a`), undo/redo 100 niveaux, commentaire (`Ctrl+/`), word-wrap (`Alt+z`), sauvegarde atomique qui conserve permissions et liens symboliques, détection des modifications faites entre-temps par quelqu'un d'autre, encodage d'origine respecté (UTF-8 ou Windows-1252 / Latin-1), reconnexion à la sauvegarde si la connexion est tombée, bandeau `⚠ PROTECTED` pour les hôtes protégés. Éditeur externe `$VISUAL`/`$EDITOR` toujours accessible avec `E`.
- Transferts d'un panneau à l'autre (`c`/`u` copie rapide, `C` copie avec options pour désactiver la conservation des permissions `chmod` ou des dates `mtime`, `m` déplacement avec `rename` instantané en local ou copie atomique + suppression sécurisée), jauge globale, garde d'écrasement (toujours active sur les hôtes protégés `prod`/`production`/`critical`), marquage (`Space`), session SSH sur l'hôte connecté (`s`), poursuite du transfert en arrière-plan si on change d'hôte (`Ctrl+x` l'annule), reconnexion au même dossier avec `r`, création de fichier (`n`) et dossier (`N`), renommage (`R`), suppression (`d`), `chmod` (`M`) et Diff dossiers (`D`).
- **Synchronisation de dossiers (`y`, avec `rsync`)** : fonctionne en local ↔ distant comme en dual-pane local ↔ local, dans une fenêtre d'Ethyr avec jauge, liste des fichiers ajoutés (`+`), modifiés (`~`) et supprimés (`-`) et erreurs. Simulation (`n`) relançable pour de vrai avec `Enter`, suppression des fichiers en trop (`x`), fichiers plus récents gardés par défaut et signalés (`▲`, option `u`), conservation séparée des permissions (`p`) et des dates (`t`), et **surveillance (`w`)** : tant qu'Ethyr est ouvert, chaque changement local est envoyé en quelques secondes ; depuis un dossier distant, la comparaison tourne toutes les 5 à 60 s. `Esc` cache la fenêtre sans arrêter la synchro, `y` la rouvre, `Ctrl+x` l'arrête. Le dialogue et la fenêtre s'utilisent aussi à la souris. Sans confirmation de votre part, la surveillance ne supprime jamais plus de 50 éléments d'un coup et s'arrête si la source devient vide. `rsync` doit être installé des deux côtés (ou en local uniquement pour la synchro locale).

### Tunnels (`[3] Tunnels`) & Snippets (`[4] Snippets`)
- Tunnels `LocalForward` / `RemoteForward` / `DynamicForward` isolés par fichier temporaire OpenSSH sanitisé (`Enter`/`Space` toggle, `a` créer, `d` supprimer, `X` tout arrêter). Quitter `ethyr` les arrête, après confirmation.
- Snippets persistés dans `~/.config/ethyr/snippets.json` avec exécution parallèle (`Enter`) sur hôte sélectionné, hôtes marqués (`Space`/`m`) ou hôtes visibles, avec confirmation si un hôte protégé est visé ou si la portée couvre tous les hôtes visibles.

## CLI rapide

```bash
ethyr                                           # Ouvre la TUI complète (clavier + souris)
ethyr ssh [user@]prod                           # Connexion SSH directe (exec, applique # dir:)
ethyr run --tag prod -- df -h                   # Exécution parallèle sur un tag (`--json`, `-c`, `-l`)
ethyr run web-1 web-2 -- uptime                 # … ou sur des hôtes : alias ou adresse exacts, jamais approchants

ethyr host ls [--tag prod] [--json]             # Inventaire SSH + Tailscale (`--names`, `--no-tailscale`)
ethyr host tags [--json]                        # Liste des tags uniques (`--no-tailscale`)
ethyr host validate                             # Audit connectivité, known_hosts, auth (`-i`, `--accept-new`, `--json`)

ethyr file open [chemin | [user@]host[:dir]]    # Explorateur local plein écran ou dual-pane SFTP
ethyr file edit <chemin | [user@]host:/path>    # Mini-éditeur plein écran (local ou distant SFTP)

ethyr session attach [user@]prod                # Attache/crée la session tmux (`-s`, `-w`, `--split`)
ethyr session ls [user@]prod                    # Liste les sessions tmux actives sur un hôte
ethyr session cluster prod-1 prod-2             # Cluster tmux multi-panes synchronisé (`--tag`, `--no-sync`)

ethyr setup config init|edit|show|validate      # Gestion & validation hors-ligne de ~/.config/ethyr/config.toml
ethyr setup shell bash|zsh|fish                 # Complétion et `ety`, un `ethyr` plus court (Alt+Enter → cd au quit)
ethyr setup completion bash|zsh|fish            # Complétion seule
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
return_to_tui = false           # true : revenir dans ethyr à la fin de la session SSH/tmux

[sftp]
confirm_overwrite = true
local_dual_pane = false         # true : ouvrir [2] Files en dual-pane local par défaut
preserve_permissions = true     # conserver les permissions (chmod) par défaut sur Copy & Rsync
preserve_timestamps = true      # conserver les dates (mtime) par défaut sur Copy & Rsync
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

Les données propres à `ethyr` (`state.json`, `snippets.json`, `bookmarks.json`, `history.json`) sont écrites de façon atomique. Un fichier illisible est signalé au démarrage et copié en `*.invalid-<date>` avant d'être remplacé.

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
