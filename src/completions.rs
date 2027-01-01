use clap::ValueEnum;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ShellKind {
    Bash,
    Zsh,
    Fish,
    Powershell,
}

/// Generate a self-contained shell completion script with dynamic host & tag lookup
/// powered by `ethyr host ls --names` and `ethyr host tags`.
pub fn generate_completion(shell: ShellKind) -> &'static str {
    match shell {
        ShellKind::Bash => BASH_COMPLETION,
        ShellKind::Zsh => ZSH_COMPLETION,
        ShellKind::Fish => FISH_COMPLETION,
        ShellKind::Powershell => POWERSHELL_COMPLETION,
    }
}

const BASH_COMPLETION: &str = r#"# ethyr dynamic completion for bash
# Install: eval "$(ethyr setup completion bash)"
_ethyr_completions() {
    local cur prev
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev="${COMP_WORDS[COMP_CWORD-1]}"

    local subcommands="ssh run host file session setup doctor help"
    local global_opts="-F --config --route --host-key --theme --print-dir -h --help -V --version"

    # Collect positional command path before COMP_CWORD, skipping option values
    local -a pos=()
    local after_double_dash=0
    local skip_next=0
    local i
    for ((i=1; i<COMP_CWORD; i++)); do
        local w="${COMP_WORDS[i]}"
        if [[ "$w" == "--" ]]; then
            after_double_dash=1
            break
        fi
        if [[ "$skip_next" -eq 1 ]]; then
            skip_next=0
            continue
        fi
        case "$w" in
            -F|--config|--route|--host-key|--theme|--print-dir|--tag|-l|--user|-s|--session|-c|--cmd|--timeout)
                skip_next=1
                continue
                ;;
            -*)
                continue
                ;;
            *)
                pos+=("$w")
                ;;
        esac
    done

    # After `--` in `ethyr run`, defer to default command/file completion
    if [[ "$after_double_dash" -eq 1 ]]; then
        COMPREPLY=()
        return 0
    fi

    # Option value completions
    case "$prev" in
        -F|--config)
            COMPREPLY=( $(compgen -f -- "$cur") )
            return 0
            ;;
        --route)
            COMPREPLY=( $(compgen -W "lan-first ts-first config tailscale" -- "$cur") )
            return 0
            ;;
        --host-key)
            COMPREPLY=( $(compgen -W "inherit accept-new ask" -- "$cur") )
            return 0
            ;;
        --theme)
            COMPREPLY=( $(compgen -W "catppuccin tokyo-night gruvbox nord dracula catppuccin-latte ansi" -- "$cur") )
            return 0
            ;;
        --print-dir)
            COMPREPLY=( $(compgen -f -- "$cur") )
            return 0
            ;;
        --tag)
            local tags
            tags="$(ethyr host tags --no-tailscale 2>/dev/null)"
            COMPREPLY=( $(compgen -W "$tags" -- "$cur") )
            return 0
            ;;
    esac

    local cmd1="${pos[0]:-}"
    local cmd2="${pos[1]:-}"

    if [[ -z "$cmd1" ]]; then
        if [[ "$cur" == -* ]]; then
            COMPREPLY=( $(compgen -W "$global_opts" -- "$cur") )
        else
            COMPREPLY=( $(compgen -W "$subcommands" -- "$cur") )
        fi
        return 0
    fi

    case "$cmd1" in
        ssh)
            if [[ "$cur" == -* ]]; then
                COMPREPLY=( $(compgen -W "-l --user $global_opts" -- "$cur") )
            else
                local hosts
                hosts="$(ethyr host ls --names --no-tailscale 2>/dev/null)"
                COMPREPLY=( $(compgen -W "$hosts" -- "$cur") )
            fi
            return 0
            ;;
        run)
            if [[ "$cur" == -* ]]; then
                COMPREPLY=( $(compgen -W "--tag -c --cmd -l --user -y --yes --json $global_opts" -- "$cur") )
            else
                local hosts
                hosts="$(ethyr host ls --names --no-tailscale 2>/dev/null)"
                COMPREPLY=( $(compgen -W "$hosts" -- "$cur") )
            fi
            return 0
            ;;
        doctor)
            if [[ "$cur" == -* ]]; then
                COMPREPLY=( $(compgen -W "--json $global_opts" -- "$cur") )
            fi
            return 0
            ;;
        host)
            if [[ -z "$cmd2" ]]; then
                COMPREPLY=( $(compgen -W "ls tags validate" -- "$cur") )
                return 0
            fi
            case "$cmd2" in
                ls)
                    if [[ "$cur" == -* ]]; then
                        COMPREPLY=( $(compgen -W "--tag --names --no-tailscale --json $global_opts" -- "$cur") )
                    else
                        local hosts
                        hosts="$(ethyr host ls --names --no-tailscale 2>/dev/null)"
                        COMPREPLY=( $(compgen -W "$hosts" -- "$cur") )
                    fi
                    ;;
                tags)
                    if [[ "$cur" == -* ]]; then
                        COMPREPLY=( $(compgen -W "--no-tailscale --json $global_opts" -- "$cur") )
                    fi
                    ;;
                validate)
                    if [[ "$cur" == -* ]]; then
                        COMPREPLY=( $(compgen -W "--tag -i --interactive --accept-new --only-issues --include-git --timeout -l --user --json $global_opts" -- "$cur") )
                    else
                        local hosts
                        hosts="$(ethyr host ls --names --no-tailscale 2>/dev/null)"
                        COMPREPLY=( $(compgen -W "$hosts" -- "$cur") )
                    fi
                    ;;
            esac
            return 0
            ;;
        file)
            if [[ -z "$cmd2" ]]; then
                COMPREPLY=( $(compgen -W "open edit" -- "$cur") )
                return 0
            fi
            case "$cmd2" in
                open|edit)
                    if [[ "$cur" == -* ]]; then
                        COMPREPLY=( $(compgen -W "-l --user $global_opts" -- "$cur") )
                    else
                        local hosts files
                        hosts="$(ethyr host ls --names --no-tailscale 2>/dev/null)"
                        files="$(compgen -f -- "$cur")"
                        COMPREPLY=( $(compgen -W "$hosts" -- "$cur") $files )
                    fi
                    ;;
            esac
            return 0
            ;;
        session)
            if [[ -z "$cmd2" ]]; then
                COMPREPLY=( $(compgen -W "attach ls cluster" -- "$cur") )
                return 0
            fi
            case "$cmd2" in
                attach)
                    if [[ "$cur" == -* ]]; then
                        COMPREPLY=( $(compgen -W "-l --user -s --session -w --window --split $global_opts" -- "$cur") )
                    else
                        local hosts
                        hosts="$(ethyr host ls --names --no-tailscale 2>/dev/null)"
                        COMPREPLY=( $(compgen -W "$hosts" -- "$cur") )
                    fi
                    ;;
                ls)
                    if [[ "$cur" == -* ]]; then
                        COMPREPLY=( $(compgen -W "-l --user $global_opts" -- "$cur") )
                    else
                        local hosts
                        hosts="$(ethyr host ls --names --no-tailscale 2>/dev/null)"
                        COMPREPLY=( $(compgen -W "$hosts" -- "$cur") )
                    fi
                    ;;
                cluster)
                    if [[ "$cur" == -* ]]; then
                        COMPREPLY=( $(compgen -W "--tag -l --user -s --session --no-sync $global_opts" -- "$cur") )
                    else
                        local hosts
                        hosts="$(ethyr host ls --names --no-tailscale 2>/dev/null)"
                        COMPREPLY=( $(compgen -W "$hosts" -- "$cur") )
                    fi
                    ;;
            esac
            return 0
            ;;
        setup)
            if [[ -z "$cmd2" ]]; then
                COMPREPLY=( $(compgen -W "config shell completion" -- "$cur") )
                return 0
            fi
            case "$cmd2" in
                config)
                    COMPREPLY=( $(compgen -W "init edit show validate" -- "$cur") )
                    ;;
                shell|completion)
                    COMPREPLY=( $(compgen -W "bash zsh fish powershell" -- "$cur") )
                    ;;
            esac
            return 0
            ;;
    esac
}
complete -F _ethyr_completions ethyr
"#;

const ZSH_COMPLETION: &str = r#"#compdef ethyr
# ethyr dynamic completion for zsh
# Install: eval "$(ethyr setup completion zsh)"

_ethyr_hosts() {
    local -a hosts
    hosts=(${(f)"$(ethyr host ls --names --no-tailscale 2>/dev/null)"})
    _describe -t hosts 'ssh/tailscale host' hosts
}

_ethyr_tags() {
    local -a tags
    tags=(${(f)"$(ethyr host tags --no-tailscale 2>/dev/null)"})
    _describe -t tags 'host tag' tags
}

_ethyr() {
    local curcontext="$curcontext" state line
    local -a subcommands
    subcommands=(
        'ssh:Quick-connect via SSH'
        'run:Execute a command in parallel across hosts'
        'host:List, inspect, and audit SSH & Tailscale hosts'
        'file:Explore and edit local or remote files over SFTP'
        'session:Manage remote tmux sessions and multi-host clusters'
        'setup:Configure Ethyr preferences and shell integration'
        'doctor:Diagnose local environment, config.toml, and OpenSSH (offline)'
        'help:Print help'
    )

    local -a global_args
    global_args=(
        '(-F --config)'{-F,--config}'[Alternate OpenSSH config file]:file:_files'
        '--route[Routing policy]:policy:(lan-first ts-first config tailscale)'
        '--host-key[StrictHostKeyChecking policy]:policy:(inherit accept-new ask)'
        '--theme[TUI color theme]:theme:(catppuccin tokyo-night gruvbox nord dracula catppuccin-latte ansi)'
        '--print-dir[Write active local directory on exit]:file:_files'
    )

    _arguments -C \
        $global_args \
        '1: :->subcmd' \
        '*::arg:->args'

    case "$state" in
        subcmd)
            _describe -t commands 'ethyr command' subcommands
            ;;
        args)
            case "${line[1]}" in
                ssh)
                    _arguments $global_args \
                        '(-l --user)'{-l,--user}'[Override SSH username]:user:' \
                        '1:host:_ethyr_hosts'
                    ;;
                run)
                    # Stop completing hosts after `--`
                    if (( ${words[(I)--]} > 0 && ${words[(I)--]} < CURRENT )); then
                        _default
                        return
                    fi
                    _arguments $global_args \
                        '--tag[Target hosts by tag]:tag:_ethyr_tags' \
                        '(-c --cmd)'{-c,--cmd}'[Explicit command string]:command:' \
                        '(-l --user)'{-l,--user}'[Override SSH username]:user:' \
                        '(-y --yes)'{-y,--yes}'[Do not ask before running on protected hosts]' \
                        '--json[Emit structured JSON output]' \
                        '*:host:_ethyr_hosts'
                    ;;
                doctor)
                    _arguments $global_args \
                        '--json[Emit structured JSON diagnostic report]'
                    ;;
                host)
                    local -a host_cmds
                    host_cmds=(
                        'ls:List SSH config & Tailscale hosts'
                        'tags:List unique tags across hosts'
                        'validate:Audit connectivity, known_hosts, and SSH auth'
                    )
                    _arguments -C \
                        '1: :->host_cmd' \
                        '*::arg:->host_args'
                    case "$state" in
                        host_cmd)
                            _describe -t commands 'host action' host_cmds
                            ;;
                        host_args)
                            case "${line[1]}" in
                                ls)
                                    _arguments $global_args \
                                        '--tag[Filter by tag]:tag:_ethyr_tags' \
                                        '--names[Print only host aliases]' \
                                        '--no-tailscale[Skip Tailscale discovery]' \
                                        '--json[Emit structured JSON inventory]' \
                                        '1:host:_ethyr_hosts'
                                    ;;
                                tags)
                                    _arguments $global_args \
                                        '--no-tailscale[Skip Tailscale discovery]' \
                                        '--json[Emit structured JSON tag list]'
                                    ;;
                                validate)
                                    _arguments $global_args \
                                        '--tag[Validate hosts matching tag]:tag:_ethyr_tags' \
                                        '(-i --interactive --accept-new)'{-i,--interactive}'[Prompt OpenSSH to accept unknown fingerprints]' \
                                        '(-i --interactive --accept-new)--accept-new[Auto-accept unknown fingerprints (TOFU)]' \
                                        '--only-issues[Only display hosts needing attention]' \
                                        '--include-git[Include Git forge hosts (User git)]' \
                                        '--timeout[SSH connect timeout in seconds]:seconds:' \
                                        '(-l --user)'{-l,--user}'[Override SSH username]:user:' \
                                        '--json[Emit structured JSON output]' \
                                        '*:host:_ethyr_hosts'
                                    ;;
                            esac
                            ;;
                    esac
                    ;;
                file)
                    local -a file_cmds
                    file_cmds=(
                        'open:Open local or dual-pane remote file explorer'
                        'edit:Edit a local or remote file in the built-in mini-editor'
                    )
                    _arguments -C \
                        '1: :->file_cmd' \
                        '*::arg:->file_args'
                    case "$state" in
                        file_cmd)
                            _describe -t commands 'file action' file_cmds
                            ;;
                        file_args)
                            case "${line[1]}" in
                                open|edit)
                                    _arguments $global_args \
                                        '(-l --user)'{-l,--user}'[Override SSH username]:user:' \
                                        '1:path or host:_alternative "files:local file:_files" "hosts:ssh host:_ethyr_hosts"'
                                    ;;
                            esac
                            ;;
                    esac
                    ;;
                session)
                    local -a session_cmds
                    session_cmds=(
                        'attach:Attach to or create a remote tmux session'
                        'ls:List active remote tmux sessions on a host'
                        'cluster:Launch a multi-host local tmux cluster'
                    )
                    _arguments -C \
                        '1: :->session_cmd' \
                        '*::arg:->session_args'
                    case "$state" in
                        session_cmd)
                            _describe -t commands 'session action' session_cmds
                            ;;
                        session_args)
                            case "${line[1]}" in
                                attach)
                                    _arguments $global_args \
                                        '(-l --user)'{-l,--user}'[Override SSH username]:user:' \
                                        '(-s --session)'{-s,--session}'[Remote tmux session name]:session:' \
                                        '(-w --window --split)'{-w,--window}'[Open in new local tmux window]' \
                                        '(-w --window --split)--split[Open in local tmux vertical split]' \
                                        '1:host:_ethyr_hosts'
                                    ;;
                                ls)
                                    _arguments $global_args \
                                        '(-l --user)'{-l,--user}'[Override SSH username]:user:' \
                                        '1:host:_ethyr_hosts'
                                    ;;
                                cluster)
                                    _arguments $global_args \
                                        '--tag[Target hosts by tag]:tag:_ethyr_tags' \
                                        '(-l --user)'{-l,--user}'[Override SSH username]:user:' \
                                        '(-s --session)'{-s,--session}'[Remote tmux session name]:session:' \
                                        '--no-sync[Disable synchronize-panes]' \
                                        '*:host:_ethyr_hosts'
                                    ;;
                            esac
                            ;;
                    esac
                    ;;
                setup)
                    local -a setup_cmds
                    setup_cmds=(
                        'config:Manage user preferences & keybindings (config.toml)'
                        'shell:Print the shell setup (completion and `ety`)'
                        'completion:Generate dynamic shell completion script'
                    )
                    _arguments -C \
                        '1: :->setup_cmd' \
                        '*::arg:->setup_args'
                    case "$state" in
                        setup_cmd)
                            _describe -t commands 'setup action' setup_cmds
                            ;;
                        setup_args)
                            case "${line[1]}" in
                                config)
                                    _arguments '1:action:(init edit show validate)'
                                    ;;
                                shell|completion)
                                    _arguments '1:shell:(bash zsh fish powershell)'
                                    ;;
                            esac
                            ;;
                    esac
                    ;;
            esac
            ;;
    esac
}

compdef _ethyr ethyr
"#;

const FISH_COMPLETION: &str = r#"# ethyr dynamic completion for fish
# Install: ethyr setup completion fish | source

function __ethyr_hosts
    ethyr host ls --names --no-tailscale 2>/dev/null
end

function __ethyr_tags
    ethyr host tags --no-tailscale 2>/dev/null
end

function __ethyr_pos_args
    set -l cmd (commandline -opc)
    set -l skip 0
    for w in $cmd[2..-1]
        if test "$w" = "--"
            break
        end
        if test $skip -eq 1
            set skip 0
            continue
        end
        switch $w
            case -F --config --route --host-key --theme --print-dir --tag -l --user -s --session -c --cmd --timeout
                set skip 1
            case '-*'
                continue
            case '*'
                echo $w
        end
    end
end

function __ethyr_after_double_dash
    set -l cmd (commandline -opc)
    contains -- -- $cmd
end

function __ethyr_at_root
    set -l pos (__ethyr_pos_args)
    test (count $pos) -eq 0
end

function __ethyr_at_sub1
    set -l target $argv[1]
    set -l pos (__ethyr_pos_args)
    test (count $pos) -eq 1; and test "$pos[1]" = "$target"
end

function __ethyr_in_sub1
    if __ethyr_after_double_dash
        return 1
    end
    set -l target $argv[1]
    set -l pos (__ethyr_pos_args)
    test (count $pos) -ge 1; and test "$pos[1]" = "$target"
end

function __ethyr_in_sub2
    if __ethyr_after_double_dash
        return 1
    end
    set -l t1 $argv[1]
    set -l t2 $argv[2]
    set -l pos (__ethyr_pos_args)
    test (count $pos) -ge 2; and test "$pos[1]" = "$t1"; and test "$pos[2]" = "$t2"
end

# Disable file completions by default
complete -c ethyr -f

# Top-level subcommands
complete -c ethyr -n __ethyr_at_root -a ssh -d 'Quick-connect via SSH'
complete -c ethyr -n __ethyr_at_root -a run -d 'Execute a command in parallel across hosts'
complete -c ethyr -n __ethyr_at_root -a host -d 'List, inspect, and audit SSH & Tailscale hosts'
complete -c ethyr -n __ethyr_at_root -a file -d 'Explore and edit local or remote files over SFTP'
complete -c ethyr -n __ethyr_at_root -a session -d 'Manage remote tmux sessions and clusters'
complete -c ethyr -n __ethyr_at_root -a setup -d 'Configure Ethyr preferences and shell integration'
complete -c ethyr -n __ethyr_at_root -a doctor -d 'Diagnose local environment, config.toml, and OpenSSH'

# Global options
complete -c ethyr -s F -l config -rF -d 'Alternate OpenSSH config file'
complete -c ethyr -l route -xa 'lan-first ts-first config tailscale' -d 'Routing policy'
complete -c ethyr -l host-key -xa 'inherit accept-new ask' -d 'StrictHostKeyChecking policy'
complete -c ethyr -l theme -xa 'catppuccin tokyo-night gruvbox nord dracula catppuccin-latte ansi' -d 'TUI color theme'
complete -c ethyr -l print-dir -rF -d 'Write active local directory on exit'

# Level 2 subcommands
complete -c ethyr -n '__ethyr_at_sub1 host' -a ls -d 'List SSH config & Tailscale hosts'
complete -c ethyr -n '__ethyr_at_sub1 host' -a tags -d 'List unique tags across hosts'
complete -c ethyr -n '__ethyr_at_sub1 host' -a validate -d 'Audit connectivity, known_hosts, and SSH auth'

complete -c ethyr -n '__ethyr_at_sub1 file' -a open -d 'Open local or dual-pane remote file explorer'
complete -c ethyr -n '__ethyr_at_sub1 file' -a edit -d 'Edit a local or remote file in the mini-editor'

complete -c ethyr -n '__ethyr_at_sub1 session' -a attach -d 'Attach to or create a remote tmux session'
complete -c ethyr -n '__ethyr_at_sub1 session' -a ls -d 'List active remote tmux sessions on a host'
complete -c ethyr -n '__ethyr_at_sub1 session' -a cluster -d 'Launch a multi-host local tmux cluster'

complete -c ethyr -n '__ethyr_at_sub1 setup' -a config -d 'Manage config.toml preferences & keybindings'
complete -c ethyr -n '__ethyr_at_sub1 setup' -a completion -d 'Generate shell completion script'

# ssh & run & doctor
complete -c ethyr -n '__ethyr_in_sub1 ssh' -a '(__ethyr_hosts)'
complete -c ethyr -n '__ethyr_in_sub1 ssh' -s l -l user -x -d 'Override SSH username'

complete -c ethyr -n '__ethyr_in_sub1 run' -a '(__ethyr_hosts)'
complete -c ethyr -n '__ethyr_in_sub1 run' -l tag -xa '(__ethyr_tags)' -d 'Target hosts by tag'
complete -c ethyr -n '__ethyr_in_sub1 run' -s c -l cmd -x -d 'Explicit command string'
complete -c ethyr -n '__ethyr_in_sub1 run' -s l -l user -x -d 'Override SSH username'
complete -c ethyr -n '__ethyr_in_sub1 run' -s y -l yes -d 'Do not ask before running on protected hosts'
complete -c ethyr -n '__ethyr_in_sub1 run' -l json -d 'Emit JSON output'

complete -c ethyr -n '__ethyr_in_sub1 doctor' -l json -d 'Emit JSON diagnostic report'

# host ls | tags | validate
complete -c ethyr -n '__ethyr_in_sub2 host ls' -a '(__ethyr_hosts)'
complete -c ethyr -n '__ethyr_in_sub2 host ls' -l tag -xa '(__ethyr_tags)' -d 'Filter by tag'
complete -c ethyr -n '__ethyr_in_sub2 host ls' -l names -d 'Print only host aliases'
complete -c ethyr -n '__ethyr_in_sub2 host ls' -l no-tailscale -d 'Skip Tailscale discovery'
complete -c ethyr -n '__ethyr_in_sub2 host ls' -l json -d 'Emit JSON inventory'

complete -c ethyr -n '__ethyr_in_sub2 host tags' -l no-tailscale -d 'Skip Tailscale discovery'
complete -c ethyr -n '__ethyr_in_sub2 host tags' -l json -d 'Emit JSON tag list'

complete -c ethyr -n '__ethyr_in_sub2 host validate' -a '(__ethyr_hosts)'
complete -c ethyr -n '__ethyr_in_sub2 host validate' -l tag -xa '(__ethyr_tags)' -d 'Validate hosts by tag'
complete -c ethyr -n '__ethyr_in_sub2 host validate' -s i -l interactive -d 'Prompt OpenSSH for unknown keys'
complete -c ethyr -n '__ethyr_in_sub2 host validate' -l accept-new -d 'Auto-accept unknown keys (TOFU)'
complete -c ethyr -n '__ethyr_in_sub2 host validate' -l only-issues -d 'Only show hosts needing attention'
complete -c ethyr -n '__ethyr_in_sub2 host validate' -l include-git -d 'Include User git hosts'
complete -c ethyr -n '__ethyr_in_sub2 host validate' -l timeout -x -d 'Connect timeout in seconds'
complete -c ethyr -n '__ethyr_in_sub2 host validate' -s l -l user -x -d 'Override SSH username'
complete -c ethyr -n '__ethyr_in_sub2 host validate' -l json -d 'Emit JSON output'

# file open | edit
complete -c ethyr -n '__ethyr_in_sub2 file open' -F -a '(__ethyr_hosts)'
complete -c ethyr -n '__ethyr_in_sub2 file open' -s l -l user -x -d 'Override SSH username'
complete -c ethyr -n '__ethyr_in_sub2 file edit' -F -a '(__ethyr_hosts)'
complete -c ethyr -n '__ethyr_in_sub2 file edit' -s l -l user -x -d 'Override SSH username'

# session attach | ls | cluster
complete -c ethyr -n '__ethyr_in_sub2 session attach' -a '(__ethyr_hosts)'
complete -c ethyr -n '__ethyr_in_sub2 session attach' -s l -l user -x -d 'Override SSH username'
complete -c ethyr -n '__ethyr_in_sub2 session attach' -s s -l session -x -d 'Remote tmux session name'
complete -c ethyr -n '__ethyr_in_sub2 session attach' -s w -l window -d 'Open in local tmux window'
complete -c ethyr -n '__ethyr_in_sub2 session attach' -l split -d 'Open in local tmux split'

complete -c ethyr -n '__ethyr_in_sub2 session ls' -a '(__ethyr_hosts)'
complete -c ethyr -n '__ethyr_in_sub2 session ls' -s l -l user -x -d 'Override SSH username'

complete -c ethyr -n '__ethyr_in_sub2 session cluster' -a '(__ethyr_hosts)'
complete -c ethyr -n '__ethyr_in_sub2 session cluster' -l tag -xa '(__ethyr_tags)' -d 'Target hosts by tag'
complete -c ethyr -n '__ethyr_in_sub2 session cluster' -s l -l user -x -d 'Override SSH username'
complete -c ethyr -n '__ethyr_in_sub2 session cluster' -s s -l session -x -d 'Remote tmux session name'
complete -c ethyr -n '__ethyr_in_sub2 session cluster' -l no-sync -d 'Disable synchronize-panes'

# setup config | shell | completion
complete -c ethyr -n '__ethyr_at_sub1 setup' -a shell -d 'Print the shell setup (completion and ety)'
complete -c ethyr -n '__ethyr_in_sub2 setup config' -a 'init edit show validate' -d 'Config action'
complete -c ethyr -n '__ethyr_in_sub2 setup completion' -a 'bash zsh fish powershell' -d 'Target shell'
complete -c ethyr -n '__ethyr_in_sub2 setup shell' -a 'bash zsh fish powershell' -d 'Target shell'
"#;

const POWERSHELL_COMPLETION: &str = r#"# ethyr dynamic completion for PowerShell
# Install ($PROFILE): ethyr setup completion powershell | Out-String | Invoke-Expression
$__ethyrCompleter = {
    param($wordToComplete, $commandAst, $cursorPosition)

    $tokens = @($commandAst.CommandElements | ForEach-Object { $_.Extent.Text })
    $subcommands = @('ssh', 'run', 'host', 'file', 'session', 'setup', 'doctor', 'help')
    $globalOpts = @('-F', '--config', '--route', '--host-key', '--theme', '--print-dir', '-h', '--help', '-V', '--version')
    $valueOpts = @('-F', '--config', '--route', '--host-key', '--theme', '--print-dir', '--tag', '-l', '--user', '-s', '--session', '-c', '--cmd', '--timeout')

    $prev = if ($tokens.Count -ge 2 -and [string]::IsNullOrEmpty($wordToComplete)) {
        $tokens[$tokens.Count - 1]
    } elseif ($tokens.Count -ge 3) {
        $tokens[$tokens.Count - 2]
    } else {
        ''
    }

    $candidates = switch ($prev) {
        '--route' { @('lan-first', 'ts-first', 'config', 'tailscale') }
        '--host-key' { @('inherit', 'accept-new', 'ask') }
        '--theme' { @('catppuccin', 'tokyo-night', 'gruvbox', 'nord', 'dracula', 'catppuccin-latte', 'ansi') }
        '--tag' { @(ethyr host tags --no-tailscale 2>$null) }
        default { $null }
    }

    if ($null -eq $candidates) {
        $pos = New-Object System.Collections.Generic.List[string]
        $skip = $false
        $limit = if ([string]::IsNullOrEmpty($wordToComplete)) { $tokens.Count } else { $tokens.Count - 1 }
        for ($i = 1; $i -lt $limit; $i++) {
            $w = $tokens[$i]
            if ($w -eq '--') { return }
            if ($skip) { $skip = $false; continue }
            if ($valueOpts -contains $w) { $skip = $true; continue }
            if ($w.StartsWith('-')) { continue }
            $pos.Add($w)
        }

        $cmd1 = if ($pos.Count -ge 1) { $pos[0] } else { '' }
        $cmd2 = if ($pos.Count -ge 2) { $pos[1] } else { '' }

        $candidates = if ([string]::IsNullOrEmpty($cmd1)) {
            if ($wordToComplete.StartsWith('-')) { $globalOpts } else { $subcommands }
        } else {
            switch ($cmd1) {
                'ssh' { if ($wordToComplete.StartsWith('-')) { @('-l', '--user') + $globalOpts } else { @(ethyr host ls --names --no-tailscale 2>$null) } }
                'run' { if ($wordToComplete.StartsWith('-')) { @('--tag', '-c', '--cmd', '-l', '--user', '-y', '--yes', '--json') + $globalOpts } else { @(ethyr host ls --names --no-tailscale 2>$null) } }
                'doctor' { @('--json') + $globalOpts }
                'host' {
                    if ([string]::IsNullOrEmpty($cmd2)) { @('ls', 'tags', 'validate') }
                    elseif ($cmd2 -eq 'ls') { if ($wordToComplete.StartsWith('-')) { @('--tag', '--names', '--no-tailscale', '--json') + $globalOpts } else { @(ethyr host ls --names --no-tailscale 2>$null) } }
                    elseif ($cmd2 -eq 'tags') { @('--no-tailscale', '--json') + $globalOpts }
                    elseif ($cmd2 -eq 'validate') { if ($wordToComplete.StartsWith('-')) { @('--tag', '-i', '--interactive', '--accept-new', '--only-issues', '--include-git', '--timeout', '-l', '--user', '--json') + $globalOpts } else { @(ethyr host ls --names --no-tailscale 2>$null) } }
                    else { @() }
                }
                'file' {
                    if ([string]::IsNullOrEmpty($cmd2)) { @('open', 'edit') }
                    elseif ($wordToComplete.StartsWith('-')) { @('-l', '--user') + $globalOpts }
                    else { @(ethyr host ls --names --no-tailscale 2>$null) }
                }
                'session' {
                    if ([string]::IsNullOrEmpty($cmd2)) { @('attach', 'ls', 'cluster') }
                    elseif ($cmd2 -eq 'attach') { if ($wordToComplete.StartsWith('-')) { @('-l', '--user', '-s', '--session', '-w', '--window', '--split') + $globalOpts } else { @(ethyr host ls --names --no-tailscale 2>$null) } }
                    elseif ($cmd2 -eq 'ls') { if ($wordToComplete.StartsWith('-')) { @('-l', '--user') + $globalOpts } else { @(ethyr host ls --names --no-tailscale 2>$null) } }
                    elseif ($cmd2 -eq 'cluster') { if ($wordToComplete.StartsWith('-')) { @('--tag', '-l', '--user', '-s', '--session', '--no-sync') + $globalOpts } else { @(ethyr host ls --names --no-tailscale 2>$null) } }
                    else { @() }
                }
                'setup' {
                    if ([string]::IsNullOrEmpty($cmd2)) { @('config', 'shell', 'completion') }
                    elseif ($cmd2 -eq 'config') { @('init', 'edit', 'show', 'validate') }
                    elseif ($cmd2 -eq 'shell' -or $cmd2 -eq 'completion') { @('bash', 'zsh', 'fish', 'powershell') }
                    else { @() }
                }
                default { @() }
            }
        }
    }

    $candidates | Where-Object { $_ -and $_.StartsWith($wordToComplete) } | ForEach-Object {
        [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_)
    }
}
Register-ArgumentCompleter -Native -CommandName ethyr -ScriptBlock $__ethyrCompleter
"#;

/// Everything a shell profile needs: the completion script, and `ety`, a short name for ethyr that
/// also moves the shell to the directory chosen with Alt+Enter.
pub fn generate_shell_setup(shell: ShellKind) -> String {
    let (before, ety) = match shell {
        ShellKind::Bash => ("", BASH_ETY),
        // Without a framework or a line of their own, zsh users have no `compdef`.
        ShellKind::Zsh => (
            "(( $+functions[compdef] )) || { autoload -Uz compinit && compinit -i }\n",
            ZSH_ETY,
        ),
        ShellKind::Fish => ("", FISH_ETY),
        ShellKind::Powershell => ("", POWERSHELL_ETY),
    };
    format!("{before}{}\n{ety}", generate_completion(shell))
}

const BASH_ETY: &str = r#"# `ety` is ethyr, and Alt+Enter in Files leaves the shell in the directory shown.
# Install: eval "$(ethyr setup shell bash)". An `ety` of your own is left alone.
case "$(type ety 2>/dev/null)" in
    '' | *ethyr*)
        function ety {
            local tmp dir rc
            tmp="$(mktemp -t ethyr-cd.XXXXXX)" || return 1
            ethyr --print-dir "$tmp" "$@"
            rc=$?
            dir="$(cat "$tmp")"
            rm -f "$tmp"
            if [ -n "$dir" ] && [ -d "$dir" ]; then
                cd -- "$dir" || return
            fi
            return "$rc"
        }
        complete -F _ethyr_completions ety
        ;;
esac
"#;

const ZSH_ETY: &str = r#"# `ety` is ethyr, and Alt+Enter in Files leaves the shell in the directory shown.
# Install: eval "$(ethyr setup shell zsh)". An `ety` of your own is left alone.
case "$(whence -f ety 2>/dev/null)" in
    '' | *ethyr*)
        function ety {
            local tmp dir rc
            tmp="$(mktemp -t ethyr-cd.XXXXXX)" || return 1
            ethyr --print-dir "$tmp" "$@"
            rc=$?
            dir="$(cat "$tmp")"
            rm -f "$tmp"
            if [ -n "$dir" ] && [ -d "$dir" ]; then
                cd -- "$dir" || return
            fi
            return "$rc"
        }
        compdef _ethyr ety
        ;;
esac
"#;

const FISH_ETY: &str = r#"# `ety` is ethyr, and Alt+Enter in Files leaves the shell in the directory shown.
# Install: ethyr setup shell fish | source. An `ety` of your own is left alone.
if not type -q ety; or functions ety 2>/dev/null | string match -q '*ethyr*'
    function ety --wraps ethyr --description 'ethyr, short, and followed by the shell'
        set -l tmp (mktemp -t ethyr-cd.XXXXXX)
        or return 1
        ethyr --print-dir "$tmp" $argv
        set -l rc $status
        set -l dir (cat "$tmp")
        rm -f "$tmp"
        if test -n "$dir"; and test -d "$dir"
            cd "$dir"
        end
        return $rc
    end
end
"#;

const POWERSHELL_ETY: &str = r#"# `ety` is ethyr, and Alt+Enter in Files leaves the shell in the directory shown.
# Install ($PROFILE): ethyr setup shell powershell | Out-String | Invoke-Expression
# An `ety` of your own is left alone.
$__ety = Get-Command ety -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $__ety -or "$($__ety.Definition)" -match 'ethyr') {
    function ety {
        # PowerShell drops the `--` of `ety run HOST -- COMMAND`: put it back.
        $words = $args
        $line = $MyInvocation.Line.Substring($MyInvocation.OffsetInLine - 1).TrimEnd()
        # Only the whole script has the next lines of a command that goes on after a backtick.
        $caller = @(Get-PSCallStack)[1]
        if ($caller -and $caller.Position) {
            $script = "$($caller.Position.StartScriptPosition.GetFullScript())"
            $rest = @($script -split '\r?\n', $MyInvocation.ScriptLineNumber)[-1]
            if ($rest.Length -ge $MyInvocation.OffsetInLine) {
                $rest = $rest.Substring($MyInvocation.OffsetInLine - 1)
                if ($rest.StartsWith($line, [System.StringComparison]::Ordinal)) { $line = $rest }
            }
        }
        $ast = [System.Management.Automation.Language.Parser]::ParseInput($line, [ref]$null, [ref]$null)
        $call = $ast.Find({ $args[0] -is [System.Management.Automation.Language.CommandAst] }, $true)
        $typed = @($call.CommandElements | ForEach-Object { $_.Extent.Text })
        $dashes = [array]::IndexOf($typed, '--')
        if ($dashes -ge 0) {
            $words = [System.Collections.ArrayList]@($args)
            $words.Insert([Math]::Max(0, $words.Count - ($typed.Count - $dashes - 1)), '--')
            $words = $words.ToArray()
        }
        $tmp = [System.IO.Path]::GetTempFileName()
        try {
            & ethyr --print-dir $tmp @words
            $dir = "$(Get-Content -LiteralPath $tmp -Raw -Encoding UTF8 -ErrorAction SilentlyContinue)".Trim()
            if ($dir -and (Test-Path -LiteralPath $dir -PathType Container)) {
                Set-Location -LiteralPath $dir
            }
        } finally {
            Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue
        }
    }
    Register-ArgumentCompleter -Native -CommandName ety -ScriptBlock $__ethyrCompleter
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_setup_holds_the_completion_and_the_short_name() {
        for (shell, completes_ety) in [
            (ShellKind::Bash, "complete -F _ethyr_completions ety"),
            (ShellKind::Zsh, "compdef _ethyr ety"),
            (ShellKind::Fish, "function ety --wraps ethyr"),
            (
                ShellKind::Powershell,
                "-CommandName ety -ScriptBlock $__ethyrCompleter",
            ),
        ] {
            let script = generate_shell_setup(shell);
            assert!(script.contains(generate_completion(shell)));
            assert!(script.contains("ethyr --print-dir"));
            assert!(script.contains(completes_ety));
            assert!(!generate_completion(shell).contains("function ety"));
        }
    }

    #[test]
    fn generates_dynamic_completions_for_all_shells() {
        for shell in [
            ShellKind::Bash,
            ShellKind::Zsh,
            ShellKind::Fish,
            ShellKind::Powershell,
        ] {
            let script = generate_completion(shell);
            assert!(script.contains("ethyr host ls --names --no-tailscale"));
            assert!(script.contains("ethyr host tags --no-tailscale"));
            assert!(script.contains("--print-dir"));
            assert!(script.contains("catppuccin-latte"));
            assert!(script.contains("ansi"));
            assert!(script.contains("ethyr setup completion"));
            assert!(script.contains("doctor"));
            assert!(script.contains("session"));
            assert!(script.contains("cluster"));
            assert!(script.contains("validate"));
            assert!(!script.contains("host-validate"));
            assert!(!script.contains("ethyr ls "));
            assert!(script.contains("accept-new"));
            assert!(script.contains("lan-first"));
        }
    }
}
