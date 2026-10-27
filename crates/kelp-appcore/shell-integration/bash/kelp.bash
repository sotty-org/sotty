# Ported from VS Code, src/vs/workbench/contrib/terminal/common/scripts/shellIntegration-bash.sh
# (microsoft/vscode 74481a315e40e6c717202ae74185a7f4621883e5).
# ---------------------------------------------------------------------------------------------
#   Copyright (c) Microsoft Corporation. All rights reserved.
#   Licensed under the MIT License. See LICENSE-vscode.txt in this directory for license information.
# ---------------------------------------------------------------------------------------------
# Kelp: the license line above pointed at License.txt in the VS Code project root.
# Kelp: Kelp starts bash as `bash --init-file <this file>` with argv[0] `bash`, because a login
# bash ignores --init-file. KELP_BASH_LOGIN=1 says this shell stands in for a login shell. See
# docs/design/shell-integration.md.
# Kelp: VS Code's OSC 633 sequences are replaced by OSC 133 (prompt and command marks), OSC 7
# (working directory) and OSC 2 (title). Dropped: the 633 properties (prompt, continuation prompt,
# rich command detection, Windows), environment reporting and its nonce, the command line in
# 633;E, continuation prompt marks, Python activation, VSCODE_ENV_* collections, the path prefix
# and the history switch.
# Kelp: every read of a variable that may be unset uses ${VAR-}, so a user file that turns on
# `set -u` does not stop startup halfway.
# Kelp: values given to `builtin local` are quoted: behind `builtin`, bash splits them into words.

# Prevent the script recursing when setting up
if [[ -n "${KELP_SHELL_INTEGRATION-}" ]]; then
	builtin return
fi

KELP_SHELL_INTEGRATION=1

# Kelp: read Kelp's variables and unset them before any user file runs, so neither those files nor
# anything started from this shell sees them.
__kelp_injection=${KELP_INJECTION-}
__kelp_login=${KELP_BASH_LOGIN-}
builtin unset KELP_INJECTION KELP_BASH_LOGIN

__kelp_get_trap() {
	# 'trap -p DEBUG' outputs a shell command like `trap -- '…shellcode…' DEBUG`.
	# The terms are quoted literals, but are not guaranteed to be on a single line.
	# (Consider a trap like $'echo foo\necho \'bar\'').
	# To parse, we splice those terms into an expression capturing them into an array.
	# This preserves the quoting of those terms: when we `eval` that expression, they are preserved exactly.
	# This is different than simply exploding the string, which would split everything on IFS, oblivious to quoting.
	builtin local -a terms
	builtin eval "terms=( $(trap -p "${1:-DEBUG}") )"
	builtin printf '%s' "${terms[2]-}"
}

# Kelp: sets $? to $1. A second argument is ignored; passing the caller's $_ there leaves $_ as it
# was, since $_ becomes the last argument of the last command.
__kelp_restore_status() {
	builtin return "$1"
}

# Run relevant rc/profile only if shell integration has been injected, not when run manually
if [ "$__kelp_injection" == "1" ]; then
	if [ -z "$__kelp_login" ]; then
		if [ -r ~/.bashrc ]; then
			. ~/.bashrc
		fi
	else
		# Imitate -l because --init-file doesn't support it:
		# run the first of these files that exists
		if [ -r /etc/profile ]; then
			. /etc/profile
		fi
		# execute the first that exists
		if [ -r ~/.bash_profile ]; then
			. ~/.bash_profile
		elif [ -r ~/.bash_login ]; then
			. ~/.bash_login
		elif [ -r ~/.profile ]; then
			. ~/.profile
		fi

		# Kelp: a login bash reads ~/.bash_logout when it exits (exit, logout, end of input) and then
		# runs the EXIT trap. Do the same with an EXIT trap that reads the file and then runs the trap
		# the user's files set, if any. An EXIT trap set later replaces this one, and ~/.bash_logout is
		# then not read.
		__kelp_user_exit_trap=$(__kelp_get_trap EXIT)
		__kelp_logout() {
			builtin local __kelp_status=$?
			if [ -r ~/.bash_logout ]; then
				. ~/.bash_logout
			fi
			__kelp_restore_status "$__kelp_status"
			builtin eval "${__kelp_user_exit_trap-}"
		}
		trap '__kelp_logout' EXIT
		# Kelp: `logout` only works in a login shell; here it exits like it would there.
		if ! builtin declare -F logout >/dev/null && ! builtin alias logout >/dev/null 2>&1; then
			logout() {
				builtin exit "$@"
			}
		fi
	fi
fi
builtin unset __kelp_injection __kelp_login

# Kelp: the user switched shell integration off by unsetting KELP_SHELL_INTEGRATION.
if [ -z "${KELP_SHELL_INTEGRATION-}" ]; then
	builtin return
fi

# Kelp: whether a command ran since the last prompt. Only commands that ran get a 133;D.
__kelp_command_ran=0
# Kelp: VS Code's __vsc_in_command_execution: 0 from a prompt until the first command after it.
__kelp_in_command=1
__kelp_bin_dir_added=0

# Kelp: bash expands \e and \a in PS1 and treats what \[ \] encloses as zero-width, so these are
# constant strings: no subshell per prompt, and the checks below can compare against them.
__kelp_prompt_start='\[\e]133;A\a\]'
__kelp_prompt_end='\[\e]133;B\a\]'

# Kelp: OSC 2 with control characters removed (an ESC or BEL would end the sequence early), first
# line only, at most 100 characters.
__kelp_title() {
	builtin local title="${1%%$'\n'*}"
	title=${title//[[:cntrl:]]/}
	builtin printf '\e]2;%s\a' "${title:0:100}"
}

# Kelp: OSC 7 replaces VS Code's 633;P;Cwd. The path is percent-encoded byte by byte; letters,
# digits and -._~/ stay as they are. Most paths have nothing to encode, so check that with one
# pattern first. bash 3.2 gives bytes above 0x7f as negative numbers, hence the & 255.
__kelp_update_cwd() {
	builtin local LC_ALL=C url="$PWD" out= c n i
	if [[ $url == *[!A-Za-z0-9/._~-]* ]]; then
		for (( i = 0; i < ${#url}; i++ )); do
			c=${url:i:1}
			case $c in
			[A-Za-z0-9/._~-]) out+=$c ;;
			*)
				builtin printf -v n '%d' "'$c"
				builtin printf -v c '%%%02X' $(( n & 255 ))
				out+=$c
				;;
			esac
		done
		url=$out
	fi
	builtin printf '\e]7;file://%s%s\a' "${HOSTNAME-}" "$url"
}

# Kelp: the app puts a `kelp` link to its command line tool in $KELP_BIN_DIR (it may be unset).
# Put that directory in front of PATH once, at the first prompt: by then /etc/profile and every
# user file has set PATH. Shells started from this one inherit PATH, so they do not add it again.
# It runs before the user's PROMPT_COMMAND: tools such as direnv record PATH there and put that copy
# back later, so PATH has to have the directory before they see it. An entry is only compared as
# written, and a directory with a colon in it would turn into two PATH entries, so it is left out.
__kelp_add_bin_dir() {
	__kelp_bin_dir_added=1
	[[ -n ${KELP_BIN_DIR-} && -d $KELP_BIN_DIR && $KELP_BIN_DIR != *:* ]] || builtin return 0
	case ":${PATH-}:" in
	*":$KELP_BIN_DIR:"*) ;;
	*) PATH="$KELP_BIN_DIR${PATH:+:$PATH}" ;;
	esac
}

# Kelp: prompt frameworks (starship) rebuild PS1 in the user's PROMPT_COMMAND, which runs before
# this, so wrap PS1 whenever it is not already wrapped.
__kelp_update_prompt() {
	if [[ $PS1 != "$__kelp_prompt_start"* ]]; then
		PS1="$__kelp_prompt_start$PS1$__kelp_prompt_end"
	fi
	__kelp_in_command=0
}

__kelp_precmd() {
	if (( __kelp_command_ran )); then
		builtin printf '\e]133;D;%s\a' "$__kelp_status"
	fi
	__kelp_command_ran=0
	__kelp_update_cwd
	# Kelp: the title is the directory with $HOME shortened to ~, like \w in a prompt.
	builtin local dir="$PWD"
	if [[ -n ${HOME-} && ( $dir == "$HOME" || $dir == "$HOME"/* ) ]]; then
		dir="~${dir#"$HOME"}"
	fi
	__kelp_title "$dir"
	__kelp_update_prompt
}

# Kelp: the title is the command bash is about to run ($BASH_COMMAND, with aliases expanded, only
# its first simple command), or the command line under bash-preexec. VS Code reads the line back
# from history, which costs a sed per command.
__kelp_preexec() {
	__kelp_command_ran=1
	builtin printf '\e]133;C\a'
	__kelp_title "$1"
}

# Kelp: the first command after a prompt marks the start of output. The DEBUG trap also runs for
# PROMPT_COMMAND (an empty Enter runs only that), which is not a command.
__kelp_debug() {
	if [[ $__kelp_in_command == 0 ]]; then
		__kelp_in_command=1
		if [[ $BASH_COMMAND != __kelp_prompt_cmd* ]]; then
			__kelp_preexec "$BASH_COMMAND"
		fi
	fi
}

# Debug trapping/preexec inspired by starship (ISC)
if [[ -n "${bash_preexec_imported-}" || -n "${__bp_imported-}" ]]; then
	__kelp_preexec_only() {
		if [[ $__kelp_in_command == 0 ]]; then
			__kelp_in_command=1
			__kelp_preexec "$1"
		fi
	}
	precmd_functions+=(__kelp_prompt_cmd)
	preexec_functions+=(__kelp_preexec_only)
else
	__kelp_user_debug_trap="$(__kelp_get_trap DEBUG)"

	if [[ -z "$__kelp_user_debug_trap" ]]; then
		trap '__kelp_debug "$_"' DEBUG
	else
		# Kelp: VS Code runs the user's DEBUG trap once per command line; Kelp runs it for every
		# command as bash would, with $? and $_ as they were before this trap.
		__kelp_debug_all() {
			builtin local __kelp_status=$?
			__kelp_debug
			__kelp_restore_status "$__kelp_status" "$1"
			builtin eval "${__kelp_user_debug_trap}"
		}
		trap '__kelp_debug_all "$_"' DEBUG
	fi
fi

__kelp_prompt_cmd() {
	__kelp_status=$?
	if (( ! __kelp_bin_dir_added )); then
		__kelp_add_bin_dir
	fi
	# Kelp: run the user's PROMPT_COMMAND (see below) with $? as the command left it. Under bash-preexec there is none here; it calls this as a precmd function.
	builtin local cmd
	__kelp_restore_status "$__kelp_status"
	for cmd in ${__kelp_original_prompt_command[@]+"${__kelp_original_prompt_command[@]}"}; do
		builtin eval "${cmd}"
	done
	__kelp_precmd
}

if [[ -z "${bash_preexec_imported-}" && -z "${__bp_imported-}" ]]; then
	# Kelp: bash 5.1 and later run every element of a PROMPT_COMMAND array, so keep them all there
	# (VS Code kept the first); older versions run only element 0. Unset before assigning: assigning a
	# string to an array only replaces element 0.
	__kelp_original_prompt_command=()
	if (( BASH_VERSINFO[0] > 5 || (BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] >= 1) )); then
		if [[ -n ${PROMPT_COMMAND+x} ]]; then
			__kelp_original_prompt_command=("${PROMPT_COMMAND[@]}")
		fi
	elif [[ -n ${PROMPT_COMMAND-} ]]; then
		__kelp_original_prompt_command=("$PROMPT_COMMAND")
	fi
	builtin unset PROMPT_COMMAND
	PROMPT_COMMAND=__kelp_prompt_cmd
fi
