# Ported from VS Code, src/vs/workbench/contrib/terminal/common/scripts/shellIntegration-env.zsh
# (microsoft/vscode 74481a315e40e6c717202ae74185a7f4621883e5).
# ---------------------------------------------------------------------------------------------
#   Copyright (c) Microsoft Corporation. All rights reserved.
#   Licensed under the MIT License. See LICENSE-vscode.txt in this directory for license information.
# ---------------------------------------------------------------------------------------------
# Kelp: the license line above pointed at License.txt in the VS Code project root.
# Kelp: Kelp points ZDOTDIR here (see docs/design/shell-integration.md). VSCODE_ZDOTDIR and
# USER_ZDOTDIR are renamed KELP_ZDOTDIR and KELP_USER_ZDOTDIR. Every expansion of a ZDOTDIR value
# is quoted, so an install path with spaces works under SH_WORD_SPLIT too.
# Kelp: every read of a variable that may be unset uses ${VAR-}, so a user file that turns on
# NO_UNSET does not stop startup halfway.

# Kelp: Kelp passes KELP_USER_ZDOTDIR only when the user had a ZDOTDIR, and KELP_ZDOTDIR_UNSET=1
# otherwise. KELP_USER_ZDOTDIR is always the directory zsh reads, which for an unset ZDOTDIR is HOME.
if [[ -n ${KELP_ZDOTDIR_UNSET-} ]]; then
	KELP_USER_ZDOTDIR="$HOME"
fi
# Kelp: recorded unconditionally, not only when the user has a .zshenv; our .zshrc needs it.
KELP_ZDOTDIR="$ZDOTDIR"

# Kelp: Kelp's variables, and ZDOTDIR while it points here, stay shell parameters only, so nothing
# started from the user's startup files (zsh -c, exec zsh, a tmux server) inherits them.
for __kelp_var in ZDOTDIR KELP_INJECTION KELP_USER_ZDOTDIR KELP_ZDOTDIR_UNSET; do
	if (( ${+parameters[$__kelp_var]} )); then
		builtin typeset +x "$__kelp_var"
	fi
done
builtin unset __kelp_var
# Kelp: whether the user's ZDOTDIR is exported. One from Kelp's environment is.
if [[ -z ${KELP_ZDOTDIR_UNSET-} ]]; then
	KELP_USER_ZDOTDIR_EXPORT=1
fi

# Kelp: ZDOTDIR as the user has it: unset, or their value, exported only if theirs was.
__kelp_user_zdotdir() {
	if [[ -n ${KELP_ZDOTDIR_UNSET-} ]]; then
		builtin unset ZDOTDIR
	else
		ZDOTDIR="$KELP_USER_ZDOTDIR"
		if [[ -n ${KELP_USER_ZDOTDIR_EXPORT-} ]]; then
			builtin export ZDOTDIR
		else
			builtin typeset -g +x ZDOTDIR
		fi
	fi
}

# Kelp: ZDOTDIR back at this directory, not exported.
__kelp_own_zdotdir() {
	ZDOTDIR="$KELP_ZDOTDIR"
	builtin typeset -g +x ZDOTDIR
}

# Kelp: puts ZDOTDIR back as the user had it and drops everything Kelp's startup files defined,
# except KELP_SHELL_INTEGRATION. Runs once: here, at the end of our .zshrc or from our .zlogin.
__kelp_finish_injection() {
	__kelp_user_zdotdir
	builtin unset KELP_USER_ZDOTDIR KELP_USER_ZDOTDIR_EXPORT KELP_ZDOTDIR KELP_ZDOTDIR_UNSET \
		KELP_INJECTION KELP_PROFILE_INITIALIZED KELP_LOGIN_INITIALIZED
	builtin unfunction __kelp_user_zdotdir __kelp_own_zdotdir __kelp_finish_injection
}

if [[ -f "$KELP_USER_ZDOTDIR/.zshenv" ]]; then
	KELP_ZDOTDIR="$ZDOTDIR"
	# Kelp: was ZDOTDIR=$USER_ZDOTDIR; the helper also unsets or exports it as the user had it.
	__kelp_user_zdotdir

	# prevent recursion
	if [[ "$KELP_USER_ZDOTDIR" != "$KELP_ZDOTDIR" ]]; then
		. "$KELP_USER_ZDOTDIR/.zshenv"
	fi

	# Kelp: was USER_ZDOTDIR=$ZDOTDIR; also records whether the user's .zshenv left ZDOTDIR set,
	# exported or unset (zsh then reads the remaining files from HOME).
	if (( ${+ZDOTDIR} )); then
		KELP_USER_ZDOTDIR="$ZDOTDIR"
		builtin unset KELP_ZDOTDIR_UNSET
		if [[ ${(t)ZDOTDIR} == *-export* ]]; then
			KELP_USER_ZDOTDIR_EXPORT=1
		else
			builtin unset KELP_USER_ZDOTDIR_EXPORT
		fi
	else
		KELP_USER_ZDOTDIR="$HOME"
		KELP_ZDOTDIR_UNSET=1
		builtin unset KELP_USER_ZDOTDIR_EXPORT
	fi
	# Kelp: was ZDOTDIR=$VSCODE_ZDOTDIR; the helper also keeps it unexported.
	__kelp_own_zdotdir
fi

# Kelp: a shell that reads no more startup files (the user's .zshenv turned RCS off) or will not
# show a prompt (zsh -c, a script) gets no integration; put everything back now.
if [[ ! -o rcs || ! -o interactive ]]; then
	__kelp_finish_injection
fi
