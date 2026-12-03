# Ported from VS Code, src/vs/workbench/contrib/terminal/common/scripts/shellIntegration-rc.zsh
# (microsoft/vscode 74481a315e40e6c717202ae74185a7f4621883e5).
# ---------------------------------------------------------------------------------------------
#   Copyright (c) Microsoft Corporation. All rights reserved.
#   Licensed under the MIT License. See LICENSE-vscode.txt in this directory for license information.
# ---------------------------------------------------------------------------------------------
# Sotty: the license line above pointed at License.txt in the VS Code project root.
# Sotty: VS Code's OSC 633 sequences are replaced by OSC 133 (prompt and command marks), OSC 7
# (working directory) and OSC 2 (title). Dropped: the 633 properties (prompt type, continuation
# prompt, rich command detection), environment reporting and its nonce, the command line in
# 633;E, continuation and right prompt marks, Python activation, VSCODE_ENV_* collections and the
# agent history fixups. See docs/design/shell-integration.md.
# Sotty: every read of a variable that may be unset uses ${VAR-}, so a user file that turns on
# NO_UNSET does not stop startup halfway.
# Sotty: is-at-least is not autoloaded; it only served the dropped environment reporting.
builtin autoload -Uz add-zsh-hook

# Prevent the script recursing when setting up
# Sotty: ZDOTDIR is switched with the helper from our .zshenv.
if [ -n "${SOTTY_SHELL_INTEGRATION-}" ]; then
	if (( ${+functions[__sotty_user_zdotdir]} )); then
		__sotty_user_zdotdir
	fi
	builtin return
fi

# This variable allows the shell to both detect that Sotty's shell integration is enabled as well
# as disable it by unsetting the variable.
SOTTY_SHELL_INTEGRATION=1

# Sotty: with this set to 1, powerlevel10k turns on its own OSC 133 marks (around its transient
# prompt too) whatever POWERLEVEL9K_TERM_SHELL_INTEGRATION says. It is the switch p10k sets for
# itself under kitty, Warp and VS Code (internal/p10k.zsh at d05a1b00, lines 7442-7443, 9123-9131
# and 9532-9533). Set before the user's .zshrc so p10k reads it when it initializes; it is part of
# p10k's hot reload signature, and re-sourcing ~/.p10k.zsh (unset -m 'POWERLEVEL9K_*') leaves it
# alone. Sotty sets no POWERLEVEL9K_* itself: p10k only offers its configuration wizard when there
# are none. Not exported. See docs/design/shell-integration.md.
if (( ! ${+__p9k_force_term_shell_integration} )); then
	typeset -gi __p9k_force_term_shell_integration=1
	__sotty_p10k_forced=1
fi

# By default, zsh will set the $HISTFILE to the $ZDOTDIR location automatically. In the case of the
# shell integration being injected, this means that the terminal will use a different history file
# to other terminals. To fix this issue, set $HISTFILE back to the default location before ~/.zshrc
# is called as that may depend upon the value.
# Sotty: on macOS it is /etc/zshrc that sets HISTFILE from ZDOTDIR. Only a HISTFILE in our directory
# is moved; one the user set, or none at all (Homebrew's zsh, NO_GLOBAL_RCS), is left alone.
if [[  "${SOTTY_INJECTION-}" == "1" && "${HISTFILE-}" == "${SOTTY_ZDOTDIR-}/.zsh_history" ]]; then
	HISTFILE="$SOTTY_USER_ZDOTDIR/.zsh_history"
fi

# Only fix up ZDOTDIR if shell integration was injected (not manually installed) and has not been called yet
# Sotty: quoted, and ZDOTDIR is switched with the helper from our .zshenv.
if [[ "${SOTTY_INJECTION-}" == "1" ]]; then
	if [[ $options[norcs] = off  && -f "$SOTTY_USER_ZDOTDIR/.zshrc" ]]; then
		SOTTY_ZDOTDIR="$ZDOTDIR"
		__sotty_user_zdotdir
		# Sotty: zsh now reads the user's .zlogin itself, so ours will not run.
		__sotty_rc_switched=1
		# A user's custom HISTFILE location might be set when their .zshrc file is sourced below
		. "$SOTTY_USER_ZDOTDIR/.zshrc"
	fi
fi

# Shell integration was disabled by the shell, exit without warning assuming either the shell has
# explicitly disabled shell integration as it's incompatible or it implements the protocol.
if [ -z "${SOTTY_SHELL_INTEGRATION-}" ]; then
	# Sotty: the shell sends its own marks, so p10k is not asked to.
	if [[ -n ${__sotty_p10k_forced-} ]]; then
		builtin unset __p9k_force_term_shell_integration __sotty_p10k_forced
	fi
	# Sotty: still restore ZDOTDIR before leaving.
	if [[ $options[login] = off || -n ${__sotty_rc_switched-} ]] && (( ${+functions[__sotty_finish_injection]} )); then
		__sotty_finish_injection
	fi
	builtin unset __sotty_rc_switched
	builtin return
fi

# Sotty: the hooks below are VS Code's precmd/preexec skeleton with the sequences above swapped in.

# Sotty: whether a command ran since the last prompt. VS Code reports an exit code-less 633;D (and
# a 633;C) after an empty Enter too; Sotty only marks commands that actually ran.
__sotty_command_ran=0

# Sotty: VS Code builds these with $(__vsc_prompt_start) on every prompt; constant strings cost no
# subshell and let the checks below compare against them.
__sotty_prompt_start=$'%{\e]133;A\a%}'
__sotty_prompt_end=$'%{\e]133;B\a%}'

# Sotty: powerlevel10k moves its precmd hook last and rebuilds PROMPT on every prompt, so the marks
# Sotty adds to PS1 last only one prompt; p10k sends them itself instead (see the switch above).
# Sotty stays quiet while p10k is loaded (its precmd is there) and initialized with its marks on
# (_POWERLEVEL9K_TERM_SHELL_INTEGRATION, set by its init at lines 7441-7443), and sends them itself
# before that and after p10k is gone. Both names are p10k internals.
__sotty_marks_wanted() {
	(( ! ${_POWERLEVEL9K_TERM_SHELL_INTEGRATION-0} || ! ${precmd_functions[(Ie)_p9k_precmd]} ))
}

# Sotty: leave the title to oh-my-zsh when it sets one, and to the user when DISABLE_AUTO_TITLE=true.
__sotty_title_wanted() {
	[[ ${DISABLE_AUTO_TITLE-} != true ]] && (( ! ${+functions[omz_termsupport_precmd]} ))
}

# Sotty: replaces VS Code's per-sequence printf helpers, and stays quiet when p10k sends 133 itself.
__sotty_semantic() {
	if __sotty_marks_wanted; then
		builtin printf '\e]133;%s\a' "$1"
	fi
}

# Sotty: OSC 2 with control characters removed (an ESC or BEL would end the sequence early), first
# line only, at most 100 characters.
__sotty_title() {
	builtin emulate -L zsh
	__sotty_title_wanted || builtin return 0
	builtin local title=${1%%$'\n'*}
	title=${title//[[:cntrl:]]/}
	builtin printf '\e]2;%s\a' "${title[1,100]}"
}

# Sotty: OSC 7 replaces VS Code's 633;P;Cwd. The path is percent-encoded byte by byte; letters,
# digits and -._~/ stay as they are. Most paths have nothing to encode, so check that with one
# glob first; otherwise encode with one substitution. Walking the bytes in a loop cost about
# 0.5 ms per prompt for a 256-byte path. (#m) sets MATCH, MBEGIN and MEND; keep them local so a
# user's integer or read-only MATCH neither breaks the encoding nor gets overwritten.
__sotty_update_cwd() {
	builtin emulate -L zsh
	builtin setopt extended_glob
	builtin local LC_ALL=C url=$PWD MATCH MBEGIN MEND
	if [[ $url == *[^A-Za-z0-9/._~-]* ]]; then
		url=${url//(#m)[^A-Za-z0-9\/._~-]/%${(l:2::0:)$(( [##16] #MATCH ))}}
	fi
	builtin printf '\e]7;file://%s%s\a' "$HOST" "$url"
}

# Sotty: prompt frameworks (powerlevel10k, starship) rebuild PS1 in their own precmd, which runs
# before ours, so wrap PS1 whenever it is not already wrapped instead of only after a command.
__sotty_update_prompt() {
	__sotty_marks_wanted || builtin return 0
	if [[ $PS1 != "$__sotty_prompt_start"* ]]; then
		__sotty_prior_prompt=$PS1
		PS1="$__sotty_prompt_start$PS1$__sotty_prompt_end"
	fi
}

# Sotty: the app puts a `sotty` link to its command line tool in $SOTTY_BIN_DIR (it may be unset).
# Put that directory in front of PATH once, at the first prompt: by then path_helper in
# /etc/zprofile and every user file (.zshrc, .zlogin) has set PATH. Shells started from this one
# inherit PATH and have no hooks, so they do not add it again. The directory and the PATH entries
# are compared after :a (repeated slashes, . and .. removed; symlinks are not resolved), so an
# entry the user wrote differently is not added twice. A directory with a colon in it would turn
# into two PATH entries, so it is left out. The hook runs first among precmd_functions and then
# removes itself: tools such as direnv record PATH in their own precmd and put that copy back
# later, so PATH has to have the directory before they see it.
__sotty_add_bin_dir() {
	builtin emulate -L zsh
	add-zsh-hook -d precmd __sotty_add_bin_dir
	[[ -n ${SOTTY_BIN_DIR-} && -d $SOTTY_BIN_DIR ]] || builtin return 0
	builtin local dir=${SOTTY_BIN_DIR:a}
	[[ $dir != *:* ]] || builtin return 0
	if (( ! ${${path:a}[(Ie)$dir]} )); then
		path=("$dir" "${path[@]}")
	fi
}

__sotty_precmd() {
	builtin local __sotty_status="$?"
	if (( __sotty_command_ran )); then
		__sotty_semantic "D;$__sotty_status"
	fi
	__sotty_command_ran=0
	__sotty_update_cwd
	__sotty_title "${(%):-%~}"
	__sotty_update_prompt
}

__sotty_preexec() {
	# Sotty: VS Code restores PS1 unconditionally; Sotty only when it is still the wrapped prompt, so a
	# prompt the user or a framework replaced in the meantime is kept.
	if [[ $PS1 == "$__sotty_prompt_start"* ]]; then
		PS1=${__sotty_prior_prompt-$PS1}
	fi
	__sotty_command_ran=1
	__sotty_semantic C
	__sotty_title "$1"
}
add-zsh-hook precmd __sotty_precmd
add-zsh-hook preexec __sotty_preexec
# Sotty: also report the directory on cd, which precmd misses in `cd dir && cmd` (the sidebar
# groups tabs by it, and agent resume types exactly that line).
add-zsh-hook chpwd __sotty_update_cwd
add-zsh-hook precmd __sotty_add_bin_dir
precmd_functions=(__sotty_add_bin_dir "${precmd_functions[@]:#__sotty_add_bin_dir}")

# Sotty: VS Code only restores ZDOTDIR here for non-login shells; Sotty also restores it for login
# shells once ZDOTDIR already points at the user's directory (zsh then skips our .zlogin).
if [[ $options[login] = off || -n ${__sotty_rc_switched-} ]]; then
	__sotty_finish_injection
fi
builtin unset __sotty_rc_switched __sotty_p10k_forced
