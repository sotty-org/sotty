# Ported from VS Code, src/vs/workbench/contrib/terminal/common/scripts/shellIntegration-env.zsh
# (microsoft/vscode 74481a315e40e6c717202ae74185a7f4621883e5).
# ---------------------------------------------------------------------------------------------
#   Copyright (c) Microsoft Corporation. All rights reserved.
#   Licensed under the MIT License. See LICENSE-vscode.txt in this directory for license information.
# ---------------------------------------------------------------------------------------------
# Sotty: the license line above pointed at License.txt in the VS Code project root.
# Sotty: Sotty points ZDOTDIR here (see docs/design/shell-integration.md). VSCODE_ZDOTDIR and
# USER_ZDOTDIR are renamed SOTTY_ZDOTDIR and SOTTY_USER_ZDOTDIR. Every expansion of a ZDOTDIR value
# is quoted, so an install path with spaces works under SH_WORD_SPLIT too.
# Sotty: every read of a variable that may be unset uses ${VAR-}, so a user file that turns on
# NO_UNSET does not stop startup halfway.

# Sotty: Sotty passes SOTTY_USER_ZDOTDIR only when the user had a ZDOTDIR, and SOTTY_ZDOTDIR_UNSET=1
# otherwise. SOTTY_USER_ZDOTDIR is always the directory zsh reads, which for an unset ZDOTDIR is HOME.
if [[ -n ${SOTTY_ZDOTDIR_UNSET-} ]]; then
	SOTTY_USER_ZDOTDIR="$HOME"
fi
# Sotty: recorded unconditionally, not only when the user has a .zshenv; our .zshrc needs it.
SOTTY_ZDOTDIR="$ZDOTDIR"

# Sotty: Sotty's variables, and ZDOTDIR while it points here, stay shell parameters only, so nothing
# started from the user's startup files (zsh -c, exec zsh, a tmux server) inherits them.
for __sotty_var in ZDOTDIR SOTTY_INJECTION SOTTY_USER_ZDOTDIR SOTTY_ZDOTDIR_UNSET; do
	if (( ${+parameters[$__sotty_var]} )); then
		builtin typeset +x "$__sotty_var"
	fi
done
builtin unset __sotty_var
# Sotty: whether the user's ZDOTDIR is exported. One from Sotty's environment is.
if [[ -z ${SOTTY_ZDOTDIR_UNSET-} ]]; then
	SOTTY_USER_ZDOTDIR_EXPORT=1
fi

# Sotty: ZDOTDIR as the user has it: unset, or their value, exported only if theirs was.
__sotty_user_zdotdir() {
	if [[ -n ${SOTTY_ZDOTDIR_UNSET-} ]]; then
		builtin unset ZDOTDIR
	else
		ZDOTDIR="$SOTTY_USER_ZDOTDIR"
		if [[ -n ${SOTTY_USER_ZDOTDIR_EXPORT-} ]]; then
			builtin export ZDOTDIR
		else
			builtin typeset -g +x ZDOTDIR
		fi
	fi
}

# Sotty: ZDOTDIR back at this directory, not exported.
__sotty_own_zdotdir() {
	ZDOTDIR="$SOTTY_ZDOTDIR"
	builtin typeset -g +x ZDOTDIR
}

# Sotty: puts ZDOTDIR back as the user had it and drops everything Sotty's startup files defined,
# except SOTTY_SHELL_INTEGRATION. Runs once: here, at the end of our .zshrc or from our .zlogin.
__sotty_finish_injection() {
	__sotty_user_zdotdir
	builtin unset SOTTY_USER_ZDOTDIR SOTTY_USER_ZDOTDIR_EXPORT SOTTY_ZDOTDIR SOTTY_ZDOTDIR_UNSET \
		SOTTY_INJECTION SOTTY_PROFILE_INITIALIZED SOTTY_LOGIN_INITIALIZED
	builtin unfunction __sotty_user_zdotdir __sotty_own_zdotdir __sotty_finish_injection
}

if [[ -f "$SOTTY_USER_ZDOTDIR/.zshenv" ]]; then
	SOTTY_ZDOTDIR="$ZDOTDIR"
	# Sotty: was ZDOTDIR=$USER_ZDOTDIR; the helper also unsets or exports it as the user had it.
	__sotty_user_zdotdir

	# prevent recursion
	if [[ "$SOTTY_USER_ZDOTDIR" != "$SOTTY_ZDOTDIR" ]]; then
		. "$SOTTY_USER_ZDOTDIR/.zshenv"
	fi

	# Sotty: was USER_ZDOTDIR=$ZDOTDIR; also records whether the user's .zshenv left ZDOTDIR set,
	# exported or unset (zsh then reads the remaining files from HOME).
	if (( ${+ZDOTDIR} )); then
		SOTTY_USER_ZDOTDIR="$ZDOTDIR"
		builtin unset SOTTY_ZDOTDIR_UNSET
		if [[ ${(t)ZDOTDIR} == *-export* ]]; then
			SOTTY_USER_ZDOTDIR_EXPORT=1
		else
			builtin unset SOTTY_USER_ZDOTDIR_EXPORT
		fi
	else
		SOTTY_USER_ZDOTDIR="$HOME"
		SOTTY_ZDOTDIR_UNSET=1
		builtin unset SOTTY_USER_ZDOTDIR_EXPORT
	fi
	# Sotty: was ZDOTDIR=$VSCODE_ZDOTDIR; the helper also keeps it unexported.
	__sotty_own_zdotdir
fi

# Sotty: a shell that reads no more startup files (the user's .zshenv turned RCS off) or will not
# show a prompt (zsh -c, a script) gets no integration; put everything back now.
if [[ ! -o rcs || ! -o interactive ]]; then
	__sotty_finish_injection
fi
