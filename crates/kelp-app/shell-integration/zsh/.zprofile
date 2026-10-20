# Ported from VS Code, src/vs/workbench/contrib/terminal/common/scripts/shellIntegration-profile.zsh
# (microsoft/vscode 74481a315e40e6c717202ae74185a7f4621883e5).
# ---------------------------------------------------------------------------------------------
#   Copyright (c) Microsoft Corporation. All rights reserved.
#   Licensed under the MIT License. See LICENSE-vscode.txt in this directory for license information.
# ---------------------------------------------------------------------------------------------

# Prevent recursive sourcing
if [[ -n "$KELP_PROFILE_INITIALIZED" ]]; then
	return
fi
# Kelp: not exported, so shells started later from this one do not inherit it.
KELP_PROFILE_INITIALIZED=1

if [[ $options[norcs] = off && -o "login" ]]; then
	# Kelp: quoted, and ZDOTDIR is switched with the helpers from our .zshenv.
	if [[ -f "$KELP_USER_ZDOTDIR/.zprofile" ]]; then
		KELP_ZDOTDIR="$ZDOTDIR"
		__kelp_user_zdotdir
		. "$KELP_USER_ZDOTDIR/.zprofile"
		__kelp_own_zdotdir
	fi

	# Kelp: VS Code's VSCODE_PATH_PREFIX is not used.
fi
