# Ported from VS Code, src/vs/workbench/contrib/terminal/common/scripts/shellIntegration-login.zsh
# (microsoft/vscode 74481a315e40e6c717202ae74185a7f4621883e5).
# ---------------------------------------------------------------------------------------------
#   Copyright (c) Microsoft Corporation. All rights reserved.
#   Licensed under the MIT License. See LICENSE-vscode.txt in this directory for license information.
# ---------------------------------------------------------------------------------------------
# Kelp: the license line above pointed at License.txt in the VS Code project root.
# Kelp: zsh only reads this file when the user has no .zshrc; otherwise our .zshrc has already
# pointed ZDOTDIR back at the user's directory and zsh reads the user's .zlogin itself.
# Kelp: every read of a variable that may be unset uses ${VAR-}, so a user file that turns on
# NO_UNSET does not stop startup halfway.

# Prevent recursive sourcing
if [[ -n "${KELP_LOGIN_INITIALIZED-}" ]]; then
	return
fi
# Kelp: not exported, so shells started later from this one do not inherit it.
KELP_LOGIN_INITIALIZED=1

# Kelp: replaces ZDOTDIR=$USER_ZDOTDIR. ZDOTDIR may now be unset, so the user's file is found
# through KELP_USER_ZDOTDIR, quoted.
__kelp_login_dir="${KELP_USER_ZDOTDIR-}"
if (( ${+functions[__kelp_finish_injection]} )); then
	__kelp_finish_injection
fi
if [[ $options[norcs] = off && -o "login" && -n "$__kelp_login_dir" && -f "$__kelp_login_dir/.zlogin" ]]; then
	. "$__kelp_login_dir/.zlogin"
fi
builtin unset __kelp_login_dir
