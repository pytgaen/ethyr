use clap::ValueEnum;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ShellKind {
    Bash,
    Zsh,
    Fish,
}

/// Generate a self-contained shell completion script with dynamic host & tag lookup
/// powered by `ethyr ls --names` and `ethyr ls --tags`.
pub fn generate_completion(shell: ShellKind) -> &'static str {
    match shell {
        ShellKind::Bash => BASH_COMPLETION,
        ShellKind::Zsh => ZSH_COMPLETION,
        ShellKind::Fish => FISH_COMPLETION,
    }
}

const BASH_COMPLETION: &str = r#"# ethyr dynamic completion for bash
# Install: eval "$(ethyr completions bash)"
_ethyr_completions() {
    local cur prev words cword
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev="${COMP_WORDS[COMP_CWORD-1]}"

    local subcommands="ssh sftp attach run host-validate ls completions help"
    local global_opts="-F --config --route --host-key --theme -h --help -V --version"

    # Find active subcommand & detect whether `--` has already been passed
    local subcmd=""
    local after_double_dash=0
    local i
    for ((i=1; i<COMP_CWORD; i++)); do
        local w="${COMP_WORDS[i]}"
        if [[ "$w" == "--" ]]; then
            after_double_dash=1
            break
        fi
        if [[ -z "$subcmd" && "$w" != -* ]]; then
            case "$w" in
                ssh|sftp|attach|run|host-validate|ls|completions|help)
                    subcmd="$w"
                    ;;
            esac
        fi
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
            COMPREPLY=( $(compgen -W "accept-new ask" -- "$cur") )
            return 0
            ;;
        --theme)
            COMPREPLY=( $(compgen -W "catppuccin tokyo-night gruvbox nord dracula" -- "$cur") )
            return 0
            ;;
        --tag)
            local tags
            tags="$(ethyr ls --tags 2>/dev/null)"
            COMPREPLY=( $(compgen -W "$tags" -- "$cur") )
            return 0
            ;;
    esac

    if [[ -z "$subcmd" ]]; then
        if [[ "$cur" == -* ]]; then
            COMPREPLY=( $(compgen -W "$global_opts" -- "$cur") )
        else
            COMPREPLY=( $(compgen -W "$subcommands" -- "$cur") )
        fi
        return 0
    fi

    case "$subcmd" in
        completions)
            COMPREPLY=( $(compgen -W "bash zsh fish" -- "$cur") )
            return 0
            ;;
        ssh|sftp)
            if [[ "$cur" == -* ]]; then
                COMPREPLY=( $(compgen -W "-l --user $global_opts" -- "$cur") )
            else
                local hosts
                hosts="$(ethyr ls --names 2>/dev/null)"
                COMPREPLY=( $(compgen -W "$hosts" -- "$cur") )
            fi
            return 0
            ;;
        attach)
            if [[ "$cur" == -* ]]; then
                COMPREPLY=( $(compgen -W "--tag -l --user -s --session --ls -w --window --split --no-sync $global_opts" -- "$cur") )
            else
                local hosts
                hosts="$(ethyr ls --names 2>/dev/null)"
                COMPREPLY=( $(compgen -W "$hosts" -- "$cur") )
            fi
            return 0
            ;;
        run)
            if [[ "$cur" == -* ]]; then
                COMPREPLY=( $(compgen -W "--tag -c --cmd -l --user --json $global_opts" -- "$cur") )
            else
                local hosts
                hosts="$(ethyr ls --names 2>/dev/null)"
                COMPREPLY=( $(compgen -W "$hosts" -- "$cur") )
            fi
            return 0
            ;;
        host-validate)
            if [[ "$cur" == -* ]]; then
                COMPREPLY=( $(compgen -W "--tag -i --interactive --accept-new --only-issues --include-git --timeout -l --user --json $global_opts" -- "$cur") )
            else
                local hosts
                hosts="$(ethyr ls --names 2>/dev/null)"
                COMPREPLY=( $(compgen -W "$hosts" -- "$cur") )
            fi
            return 0
            ;;
        ls)
            if [[ "$cur" == -* ]]; then
                COMPREPLY=( $(compgen -W "--tag --names --tags --no-tailscale --json $global_opts" -- "$cur") )
            else
                local hosts
                hosts="$(ethyr ls --names 2>/dev/null)"
                COMPREPLY=( $(compgen -W "$hosts" -- "$cur") )
            fi
            return 0
            ;;
    esac
}
complete -F _ethyr_completions ethyr
"#;

const ZSH_COMPLETION: &str = r#"#compdef ethyr
# ethyr dynamic completion for zsh
# Install: eval "$(ethyr completions zsh)"

_ethyr_hosts() {
    local -a hosts
    hosts=(${(f)"$(ethyr ls --names 2>/dev/null)"})
    _describe -t hosts 'ssh/tailscale host' hosts
}

_ethyr_tags() {
    local -a tags
    tags=(${(f)"$(ethyr ls --tags 2>/dev/null)"})
    _describe -t tags 'host tag' tags
}

_ethyr() {
    local curcontext="$curcontext" state line
    local -a subcommands
    subcommands=(
        'ssh:Quick-connect via SSH'
        'sftp:Open dual-pane SFTP directly on a host'
        'attach:Attach to remote tmux or launch multi-host cluster'
        'run:Execute a command in parallel across hosts'
        'host-validate:Audit connectivity, known_hosts, and SSH auth'
        'ls:List SSH config & Tailscale hosts'
        'completions:Generate dynamic shell completion script'
        'help:Print help'
    )

    local -a global_args
    global_args=(
        '(-F --config)'{-F,--config}'[Alternate OpenSSH config file]:file:_files'
        '--route[Routing policy]:policy:(lan-first ts-first config tailscale)'
        '--host-key[StrictHostKeyChecking policy]:policy:(accept-new ask)'
        '--theme[TUI color theme]:theme:(catppuccin tokyo-night gruvbox nord dracula)'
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
                ssh|sftp)
                    _arguments $global_args \
                        '(-l --user)'{-l,--user}'[Override SSH username]:user:' \
                        '1:host:_ethyr_hosts'
                    ;;
                attach)
                    _arguments $global_args \
                        '--tag[Target hosts by tag]:tag:_ethyr_tags' \
                        '(-l --user)'{-l,--user}'[Override SSH username]:user:' \
                        '(-s --session)'{-s,--session}'[Remote tmux session name]:session:' \
                        '--ls[List active remote tmux sessions]' \
                        '(-w --window)'{-w,--window}'[Open in new local tmux window]' \
                        '--split[Open in local tmux vertical split]' \
                        '--no-sync[Disable synchronize-panes for clusters]' \
                        '*:host:_ethyr_hosts'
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
                        '--json[Emit structured JSON output]' \
                        '*:host:_ethyr_hosts'
                    ;;
                host-validate)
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
                ls)
                    _arguments $global_args \
                        '--tag[Filter by tag]:tag:_ethyr_tags' \
                        '--names[Print only host aliases]' \
                        '--tags[Print unique tags]' \
                        '--no-tailscale[Skip Tailscale discovery]' \
                        '--json[Emit structured JSON inventory]' \
                        '1:host:_ethyr_hosts'
                    ;;
                completions)
                    _arguments '1:shell:(bash zsh fish)'
                    ;;
            esac
            ;;
    esac
}

compdef _ethyr ethyr
"#;

const FISH_COMPLETION: &str = r#"# ethyr dynamic completion for fish
# Install: ethyr completions fish | source

function __ethyr_hosts
    ethyr ls --names 2>/dev/null
end

function __ethyr_tags
    ethyr ls --tags 2>/dev/null
end

function __ethyr_needs_subcommand
    set -l cmd (commandline -opc)
    for w in $cmd[2..-1]
        switch $w
            case ssh sftp attach run host-validate ls completions help
                return 1
        end
    end
    return 0
end

function __ethyr_using_subcommand
    set -l target $argv[1]
    set -l cmd (commandline -opc)
    for w in $cmd[2..-1]
        if test "$w" = "--"
            return 1
        end
        if test "$w" = "$target"
            return 0
        end
    end
    return 1
end

# Disable file completions by default
complete -c ethyr -f

# Subcommands
complete -c ethyr -n __ethyr_needs_subcommand -a ssh -d 'Quick-connect via SSH'
complete -c ethyr -n __ethyr_needs_subcommand -a sftp -d 'Open dual-pane SFTP on a host'
complete -c ethyr -n __ethyr_needs_subcommand -a attach -d 'Attach to remote tmux or multi-host cluster'
complete -c ethyr -n __ethyr_needs_subcommand -a run -d 'Execute a command in parallel across hosts'
complete -c ethyr -n __ethyr_needs_subcommand -a host-validate -d 'Audit connectivity, known_hosts, and SSH auth'
complete -c ethyr -n __ethyr_needs_subcommand -a ls -d 'List SSH config & Tailscale hosts'
complete -c ethyr -n __ethyr_needs_subcommand -a completions -d 'Generate shell completion script'

# Global options
complete -c ethyr -s F -l config -rF -d 'Alternate OpenSSH config file'
complete -c ethyr -l route -xa 'lan-first ts-first config tailscale' -d 'Routing policy'
complete -c ethyr -l host-key -xa 'accept-new ask' -d 'StrictHostKeyChecking policy'
complete -c ethyr -l theme -xa 'catppuccin tokyo-night gruvbox nord dracula' -d 'TUI color theme'

# Dynamic host completions
complete -c ethyr -n '__ethyr_using_subcommand ssh' -a '(__ethyr_hosts)'
complete -c ethyr -n '__ethyr_using_subcommand sftp' -a '(__ethyr_hosts)'
complete -c ethyr -n '__ethyr_using_subcommand attach' -a '(__ethyr_hosts)'
complete -c ethyr -n '__ethyr_using_subcommand run' -a '(__ethyr_hosts)'
complete -c ethyr -n '__ethyr_using_subcommand host-validate' -a '(__ethyr_hosts)'
complete -c ethyr -n '__ethyr_using_subcommand ls' -a '(__ethyr_hosts)'

# Subcommand options
complete -c ethyr -n '__ethyr_using_subcommand ssh' -s l -l user -x -d 'Override SSH username'
complete -c ethyr -n '__ethyr_using_subcommand sftp' -s l -l user -x -d 'Override SSH username'

complete -c ethyr -n '__ethyr_using_subcommand attach' -l tag -xa '(__ethyr_tags)' -d 'Target hosts by tag'
complete -c ethyr -n '__ethyr_using_subcommand attach' -s l -l user -x -d 'Override SSH username'
complete -c ethyr -n '__ethyr_using_subcommand attach' -s s -l session -x -d 'Remote tmux session name'
complete -c ethyr -n '__ethyr_using_subcommand attach' -l ls -d 'List active remote tmux sessions'
complete -c ethyr -n '__ethyr_using_subcommand attach' -s w -l window -d 'Open in local tmux window'
complete -c ethyr -n '__ethyr_using_subcommand attach' -l split -d 'Open in local tmux split'
complete -c ethyr -n '__ethyr_using_subcommand attach' -l no-sync -d 'Disable synchronize-panes'

complete -c ethyr -n '__ethyr_using_subcommand run' -l tag -xa '(__ethyr_tags)' -d 'Target hosts by tag'
complete -c ethyr -n '__ethyr_using_subcommand run' -s c -l cmd -x -d 'Explicit command string'
complete -c ethyr -n '__ethyr_using_subcommand run' -s l -l user -x -d 'Override SSH username'
complete -c ethyr -n '__ethyr_using_subcommand run' -l json -d 'Emit JSON output'

complete -c ethyr -n '__ethyr_using_subcommand host-validate' -l tag -xa '(__ethyr_tags)' -d 'Validate hosts by tag'
complete -c ethyr -n '__ethyr_using_subcommand host-validate' -s i -l interactive -d 'Prompt OpenSSH for unknown keys'
complete -c ethyr -n '__ethyr_using_subcommand host-validate' -l accept-new -d 'Auto-accept unknown keys (TOFU)'
complete -c ethyr -n '__ethyr_using_subcommand host-validate' -l only-issues -d 'Only show hosts needing attention'
complete -c ethyr -n '__ethyr_using_subcommand host-validate' -l include-git -d 'Include User git hosts'
complete -c ethyr -n '__ethyr_using_subcommand host-validate' -l timeout -x -d 'Connect timeout in seconds'
complete -c ethyr -n '__ethyr_using_subcommand host-validate' -s l -l user -x -d 'Override SSH username'
complete -c ethyr -n '__ethyr_using_subcommand host-validate' -l json -d 'Emit JSON output'

complete -c ethyr -n '__ethyr_using_subcommand ls' -l tag -xa '(__ethyr_tags)' -d 'Filter by tag'
complete -c ethyr -n '__ethyr_using_subcommand ls' -l names -d 'Print only host aliases'
complete -c ethyr -n '__ethyr_using_subcommand ls' -l tags -d 'Print unique tags'
complete -c ethyr -n '__ethyr_using_subcommand ls' -l no-tailscale -d 'Skip Tailscale discovery'
complete -c ethyr -n '__ethyr_using_subcommand ls' -l json -d 'Emit JSON inventory'

complete -c ethyr -n '__ethyr_using_subcommand completions' -a 'bash zsh fish' -d 'Target shell'
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_dynamic_completions_for_all_shells() {
        for shell in [ShellKind::Bash, ShellKind::Zsh, ShellKind::Fish] {
            let script = generate_completion(shell);
            assert!(script.contains("ethyr ls --names"));
            assert!(script.contains("ethyr ls --tags"));
            assert!(script.contains("host-validate"));
            assert!(script.contains("accept-new"));
            assert!(script.contains("lan-first"));
        }
    }
}
