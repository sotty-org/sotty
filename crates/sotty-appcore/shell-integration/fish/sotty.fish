# Sotty starts fish as `fish -C 'source <this file>'`, which runs after the user's configuration
# (conf.d, config.fish). fish 4.0 and later mark the prompt and commands (OSC 133), report the
# working directory (OSC 7) and set the title themselves, so this file only puts the directory
# with the `sotty` command line tool ($SOTTY_BIN_DIR, may be unset) in front of PATH. See
# docs/design/shell-integration.md.
#
# `set -gx`, not fish_add_path: that one stores fish_user_paths as a universal variable, which
# would write to the user's fish_variables. A directory with a colon in it would turn into two
# PATH entries for programs started from fish, so it is left out.
if status is-interactive
    and set -q SOTTY_BIN_DIR
    and test -d "$SOTTY_BIN_DIR"
    and not string match -q -- '*:*' "$SOTTY_BIN_DIR"
    and not contains -- "$SOTTY_BIN_DIR" $PATH
    set -gx PATH "$SOTTY_BIN_DIR" $PATH
end
