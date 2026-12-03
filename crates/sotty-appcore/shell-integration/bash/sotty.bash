# Ported from VS Code, src/vs/workbench/contrib/terminal/common/scripts/shellIntegration-bash.sh
# (microsoft/vscode 74481a315e40e6c717202ae74185a7f4621883e5).
# ---------------------------------------------------------------------------------------------
#   Copyright (c) Microsoft Corporation. All rights reserved.
#   Licensed under the MIT License. See LICENSE-vscode.txt in this directory for license information.
# ---------------------------------------------------------------------------------------------
# Sotty: the license line above pointed at License.txt in the VS Code project root.
# Sotty: Sotty starts bash as `bash --init-file <this file>` with argv[0] `bash`, because a login
# bash ignores --init-file. SOTTY_BASH_LOGIN=1 says this shell stands in for a login shell. See
# docs/design/shell-integration.md.
# Sotty: VS Code's OSC 633 sequences are replaced by OSC 133 (prompt and command marks), OSC 7
# (working directory) and OSC 2 (title). Dropped: the 633 properties (prompt, continuation prompt,
# rich command detection, Windows), environment reporting and its nonce, the command line in
# 633;E, continuation prompt marks, Python activation, VSCODE_ENV_* collections, the path prefix
# and the history switch.
# Sotty: every read of a variable that may be unset uses ${VAR-}, so a user file that turns on
# `set -u` does not stop startup halfway.
# Sotty: values given to `builtin local` are quoted: behind `builtin`, bash splits them into words.

# Prevent the script recursing when setting up
if [[ -n "${SOTTY_SHELL_INTEGRATION-}" ]]; then
	builtin return
fi

SOTTY_SHELL_INTEGRATION=1

# Sotty: read Sotty's variables and unset them before any user file runs, so neither those files nor
# anything started from this shell sees them.
__sotty_injection=${SOTTY_INJECTION-}
__sotty_login=${SOTTY_BASH_LOGIN-}
builtin unset SOTTY_INJECTION SOTTY_BASH_LOGIN

__sotty_get_trap() {
	# 'trap -p DEBUG' outputs a shell command like `trap -- '…shellcode…' DEBUG`.
	# The terms are quoted literals, but are not guaranteed to be on a single line.
	# (Consider a trap like $'echo foo\necho \'bar\'').
	# To parse, we splice those terms into an expression capturing them into an array.
	# This preserves the quoting of those terms: when we `eval` that expression, they are preserved exactly.
	# This is different than simply exploding the string, which would split everything on IFS, oblivious to quoting.
	# Sotty: the diagram of the four terms is left out; the trap's code is terms[2].
	builtin local -a terms
	builtin eval "terms=( $(trap -p "${1:-DEBUG}") )"
	builtin printf '%s' "${terms[2]-}"
}

# Sotty: sets $? to $1. A second argument is ignored; passing the caller's $_ there leaves $_ as it
# was, since $_ becomes the last argument of the last command.
__sotty_restore_status() {
	builtin return "$1"
}

# Sotty: puts the DEBUG trap taken after the user's files (see below) back as it was.
__sotty_restore_debug_trap() {
	if [[ -n $__sotty_user_debug_trap ]]; then
		trap -- "$__sotty_user_debug_trap" DEBUG
	fi
}

# Run relevant rc/profile only if shell integration has been injected, not when run manually
if [ "$__sotty_injection" == "1" ]; then
	if [ -z "$__sotty_login" ]; then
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
	fi
fi
# Sotty: take the DEBUG trap the user's files set, if any, and switch it off until the end of this
# file, so it does not run for every command here. The hooks at the end run it again, or put it
# back under bash-preexec. It still runs for these two commands. They cannot go in a function:
# bash clears the DEBUG trap while a function runs and puts it back when the function returns.
__sotty_user_debug_trap=$(__sotty_get_trap DEBUG)
trap - DEBUG

# Sotty: a login bash reads ~/.bash_logout when it exits (exit, logout, end of input) and then runs
# the EXIT trap. Do the same with an EXIT trap that reads the file and then runs the trap the
# user's files set, if any. An EXIT trap set later replaces this one, and ~/.bash_logout is then not
# read. A login bash killed by SIGHUP runs only the EXIT trap. The trap cannot see why the shell
# ends, but after a hangup the terminal no longer takes writes: write an attribute reset to it
# first and read ~/.bash_logout only if that works. The write runs in a subshell: in bash 3.2 a
# failed write stays buffered and would come out with the next output.
if [[ $__sotty_injection == 1 && -n $__sotty_login ]]; then
	__sotty_user_exit_trap=$(__sotty_get_trap EXIT)
	__sotty_logout() {
		builtin local __sotty_status=$?
		if ( builtin printf '\e[m' >/dev/tty ) 2>/dev/null && [ -r ~/.bash_logout ]; then
			. ~/.bash_logout
		fi
		__sotty_restore_status "$__sotty_status"
		builtin eval "${__sotty_user_exit_trap-}"
	}
	trap '__sotty_logout' EXIT
	# Sotty: `logout` only works in a login shell; here it exits like it would there.
	if ! builtin declare -F logout >/dev/null && ! builtin alias logout >/dev/null 2>&1; then
		logout() {
			builtin exit "$@"
		}
	fi
fi
builtin unset __sotty_injection __sotty_login

# Sotty: the user switched shell integration off by unsetting SOTTY_SHELL_INTEGRATION.
if [ -z "${SOTTY_SHELL_INTEGRATION-}" ]; then
	__sotty_restore_debug_trap
	builtin return
fi

# Sotty: whether a command ran since the last prompt. Only commands that ran get a 133;D.
__sotty_command_ran=0
# Sotty: VS Code's __vsc_in_command_execution: 0 from a prompt until the first command after it.
__sotty_in_command=1
__sotty_bin_dir_added=0

# Sotty: bash expands \e and \a in PS1 and treats what \[ \] encloses as zero-width, so these are
# constant strings: no subshell per prompt, and the checks below can compare against them.
__sotty_prompt_start='\[\e]133;A\a\]'
__sotty_prompt_end='\[\e]133;B\a\]'

# Sotty: OSC 2 with control characters removed (an ESC or BEL would end the sequence early), first
# line only, at most 100 characters.
__sotty_title() {
	builtin local title="${1%%$'\n'*}"
	title=${title//[[:cntrl:]]/}
	builtin printf '\e]2;%s\a' "${title:0:100}"
}

# Sotty: OSC 7 replaces VS Code's 633;P;Cwd. The path is percent-encoded byte by byte; letters,
# digits and -._~/ stay as they are. Most paths have nothing to encode, so check that with one
# pattern first. bash 3.2 gives bytes above 0x7f as negative numbers, hence the & 255.
__sotty_update_cwd() {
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

# Sotty: the app puts a `sotty` link to its command line tool in $SOTTY_BIN_DIR (it may be unset).
# Put that directory in front of PATH once, at the first prompt: by then /etc/profile and every
# user file has set PATH. Shells started from this one inherit PATH, so they do not add it again.
# It runs before the user's PROMPT_COMMAND: tools such as direnv record PATH there and put that copy
# back later, so PATH has to have the directory before they see it. An entry is only compared as
# written, and a directory with a colon in it would turn into two PATH entries, so it is left out.
__sotty_add_bin_dir() {
	__sotty_bin_dir_added=1
	[[ -n ${SOTTY_BIN_DIR-} && -d $SOTTY_BIN_DIR && $SOTTY_BIN_DIR != *:* ]] || builtin return 0
	case ":${PATH-}:" in
	*":$SOTTY_BIN_DIR:"*) ;;
	*) PATH="$SOTTY_BIN_DIR${PATH:+:$PATH}" ;;
	esac
}

# Sotty: prompt frameworks (starship) rebuild PS1 in the user's PROMPT_COMMAND, which runs before
# this, so wrap PS1 whenever it is not already wrapped.
__sotty_update_prompt() {
	if [[ $PS1 != "$__sotty_prompt_start"* ]]; then
		PS1="$__sotty_prompt_start$PS1$__sotty_prompt_end"
	fi
	__sotty_in_command=0
}

__sotty_precmd() {
	if (( __sotty_command_ran )); then
		builtin printf '\e]133;D;%s\a' "$__sotty_status"
	fi
	__sotty_command_ran=0
	__sotty_update_cwd
	# Sotty: the title is the directory with $HOME shortened to ~, like \w in a prompt.
	builtin local dir="$PWD"
	if [[ -n ${HOME-} && ( $dir == "$HOME" || $dir == "$HOME"/* ) ]]; then
		dir="~${dir#"$HOME"}"
	fi
	__sotty_title "$dir"
	__sotty_update_prompt
}

# Sotty: the title is the command bash is about to run ($BASH_COMMAND, with aliases expanded, only
# its first simple command), or the command line under bash-preexec. VS Code reads the line back
# from history, which costs a sed per command.
__sotty_preexec() {
	__sotty_command_ran=1
	builtin printf '\e]133;C\a'
	__sotty_title "$1"
}

# Sotty: the first command after a prompt marks the start of output. The DEBUG trap also runs for
# Sotty's own commands, which are not commands the user typed: PROMPT_COMMAND (an empty Enter runs
# only that) and a trap that runs at a prompt, such as the EXIT trap when the shell ends there.
# Bash does not update $BASH_COMMAND for a trap. In bash 3.2 it then still names the last command
# Sotty ran for the prompt; later versions name the command typed before it. See
# docs/design/shell-integration.md.
__sotty_debug() {
	if [[ $__sotty_in_command == 0 ]]; then
		__sotty_in_command=1
		if [[ $BASH_COMMAND != __sotty_* ]]; then
			__sotty_preexec "$BASH_COMMAND"
		fi
	fi
}

# Sotty: moves what PROMPT_COMMAND holds to the end of __sotty_original_prompt_command and leaves
# only __sotty_prompt_cmd there. bash 5.1 and later run every element of a PROMPT_COMMAND array, so
# keep them all (VS Code kept the first); older versions run only element 0. Unset before
# assigning: assigning a string to an array only replaces element 0.
__sotty_take_prompt_command() {
	builtin local __sotty_cmd
	if (( BASH_VERSINFO[0] > 5 || (BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] >= 1) )); then
		for __sotty_cmd in ${PROMPT_COMMAND[@]+"${PROMPT_COMMAND[@]}"}; do
			if [[ $__sotty_cmd != __sotty_prompt_cmd ]]; then
				__sotty_original_prompt_command+=("$__sotty_cmd")
			fi
		done
	elif [[ -n ${PROMPT_COMMAND-} && ${PROMPT_COMMAND-} != __sotty_prompt_cmd ]]; then
		__sotty_original_prompt_command+=("$PROMPT_COMMAND")
	fi
	builtin unset PROMPT_COMMAND
	PROMPT_COMMAND=__sotty_prompt_cmd
}

__sotty_prompt_cmd() {
	builtin local __sotty_s=$?
	# Sotty: called again from the user's commands below: a string taken from PROMPT_COMMAND such as
	# `__sotty_prompt_cmd; foo` still holds this call. Nothing to do.
	if [[ ${FUNCNAME[1]-} == __sotty_prompt_cmd ]]; then
		builtin return "$__sotty_s"
	fi
	__sotty_status=$__sotty_s
	if (( ! __sotty_bin_dir_added )); then
		__sotty_add_bin_dir
	fi
	# Sotty: run the user's PROMPT_COMMAND with $? as the command left it. Under bash-preexec there is
	# none here; it calls this as a precmd function.
	builtin local cmd
	__sotty_restore_status "$__sotty_status"
	for cmd in ${__sotty_original_prompt_command[@]+"${__sotty_original_prompt_command[@]}"}; do
		builtin eval "${cmd}"
	done
	# Sotty: something was added to PROMPT_COMMAND after startup (`PROMPT_COMMAND+=...` at a prompt,
	# a tool loaded by the commands above). Bash already holds a copy and runs it after this
	# function at this prompt; from the next prompt on it runs above, after the earlier commands.
	if (( __sotty_owns_prompt_command )) && [[ ${PROMPT_COMMAND[*]-} != __sotty_prompt_cmd ]]; then
		__sotty_take_prompt_command
	fi
	__sotty_precmd
}

__sotty_owns_prompt_command=0
if [[ -z "${bash_preexec_imported-}" && -z "${__bp_imported-}" ]]; then
	__sotty_original_prompt_command=()
	__sotty_take_prompt_command
	__sotty_owns_prompt_command=1
fi

# Debug trapping/preexec inspired by starship (ISC)
# Sotty: set last, so that neither this trap nor the user's runs for the commands of this file.
if [[ -n "${bash_preexec_imported-}" || -n "${__bp_imported-}" ]]; then
	__sotty_preexec_only() {
		if [[ $__sotty_in_command == 0 ]]; then
			__sotty_in_command=1
			__sotty_preexec "$1"
		fi
	}
	precmd_functions+=(__sotty_prompt_cmd)
	preexec_functions+=(__sotty_preexec_only)
	__sotty_restore_debug_trap
elif [[ -z "$__sotty_user_debug_trap" ]]; then
	trap '__sotty_debug "$_"' DEBUG
else
	# Sotty: VS Code runs the user's DEBUG trap once per command line; Sotty runs it for every
	# command as bash would, with $? and $_ as they were before this trap.
	__sotty_debug_all() {
		builtin local __sotty_status=$?
		__sotty_debug
		__sotty_restore_status "$__sotty_status" "$1"
		builtin eval "${__sotty_user_debug_trap}"
	}
	trap '__sotty_debug_all "$_"' DEBUG
fi
