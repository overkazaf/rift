# Rift zsh integration: OSC 133 (A/B/C/D) semantic prompts + OSC 7 cwd.
#
# Loaded from .zshenv, i.e. BEFORE the user's .zshrc. Hooks are therefore
# installed lazily by a one-shot precmd function that runs just before the
# first prompt, once .zshrc (oh-my-zsh, powerlevel10k, starship, ...) has
# finished. Because we never touch PS1/PROMPT, prompt frameworks that rebuild
# the prompt asynchronously keep working: the end-of-prompt mark (B) is
# emitted from the zle-line-init hook, which fires after the prompt is drawn.

[[ -n "$_RIFT_INTEGRATION_LOADED" ]] && return 0
[[ -t 1 ]] || return 0
typeset -g _RIFT_INTEGRATION_LOADED=1
typeset -g _rift_cmd_ran=0
typeset -gi _rift_cols=0
typeset -ga _rift_pipestatus=()

# Percent-encode $1 into $REPLY (RFC 3986 unreserved chars + '/').
_rift_urlencode() {
  emulate -L zsh
  local LC_ALL=C str=$1 out= c h i
  if [[ $str != *[^A-Za-z0-9/._~-]* ]]; then
    REPLY=$str
    return
  fi
  for (( i = 1; i <= ${#str}; i++ )); do
    c=${str[i]}
    if [[ $c == [A-Za-z0-9/._~-] ]]; then
      out+=$c
    else
      builtin printf -v h '%%%02X' "'$c"
      out+=$h
    fi
  done
  REPLY=$out
}

_rift_osc7() {
  builtin local REPLY
  _rift_urlencode "$PWD"
  builtin printf '\e]7;file://%s%s\a' "${HOST:-localhost}" "$REPLY"
}

# precmd: command finished (D), then new prompt (A) + cwd.
# Appended after user `.zshrc` precmd hooks (p10k, starship, ...) so those
# hooks observe `$pipestatus` untouched; Zsh's `callhookfunc` (`noreturnval=1`)
# automatically restores `$?` before each `precmd_functions` entry.
_rift_precmd() {
  builtin local s=$? p="${pipestatus[*]}"
  _rift_pipestatus=(${=p})
  if (( _rift_cmd_ran )); then
    builtin printf '\e]133;D;%d\a' "$s"
    _rift_cmd_ran=0
  fi
  builtin printf '\e]133;A\a'
  _rift_osc7
  return $s
}

# Escape $1 into $REPLY for OSC 633;E: `\` -> `\\`, `;` and control chars
# -> `\xNN` (so the payload never contains a raw terminator or separator).
_rift_escape() {
  emulate -L zsh
  local LC_ALL=C s=${1[1,8192]} out= c h
  if [[ $s != *[[:cntrl:]]* && $s != *'\'* && $s != *';'* ]]; then
    REPLY=$s
    return
  fi
  for c in ${(s::)s}; do
    case $c in
      '\') out+='\\' ;;
      ';') out+='\x3b' ;;
      [[:cntrl:]]) printf -v h '\\x%02x' "'$c"; out+=$h ;;
      *) out+=$c ;;
    esac
  done
  REPLY=$out
}

# preexec: user hit Enter on a real command; output starts now (C). The exact
# command text ($1, as typed) is sent first via OSC 633;E so Rift never has to
# scrape it off a screen that p10k/starship right prompts, transient prompts
# and autosuggestions have drawn on.
_rift_preexec() {
  _rift_cmd_ran=1
  builtin local REPLY
  _rift_escape "$1"
  builtin printf '\e]633;E;%s\a\e]133;C\a' "$REPLY"
}

# zle-line-init: prompt fully drawn, cursor sits where input starts (B).
_rift_line_init() {
  _rift_cols=$COLUMNS
  builtin printf '\e]133;B\a'
}

# Re-emit `133;B` if `$COLUMNS` changed while ZLE is active at the prompt start
# (after `clear_prompt_for_resize` wiped the old prompt and Zsh redrew it).
_rift_sync_cols_mark() {
  if zle && (( _rift_cols != COLUMNS )); then
    _rift_cols=$COLUMNS
    if (( CURSOR == 0 )); then
      builtin printf '\e]133;B\a'
    fi
  fi
}

_rift_line_pre_redraw() {
  _rift_sync_cols_mark
}

# One-shot: runs before the first prompt, after all of .zshrc has loaded.
_rift_bootstrap() {
  builtin local s=$? p="${pipestatus[*]}"
  _rift_pipestatus=(${=p})
  add-zsh-hook -d precmd _rift_bootstrap
  unfunction _rift_bootstrap 2>/dev/null
  # Append via `add-zsh-hook` so `.zshrc` precmd hooks (starship, p10k, omz)
  # run first and read untouched `$pipestatus` while Zsh still restores `$?`
  # for `_rift_precmd` before `$PROMPT` is rendered.
  add-zsh-hook precmd _rift_precmd
  add-zsh-hook preexec _rift_preexec
  add-zsh-hook chpwd _rift_osc7
  if (( $+functions[add-zle-hook-widget] )); then
    add-zle-hook-widget line-init _rift_line_init
    add-zle-hook-widget line-pre-redraw _rift_line_pre_redraw
  fi
  if (( $+functions[TRAPWINCH] )); then
    functions -c TRAPWINCH _rift_orig_trapwinch
    TRAPWINCH() {
      _rift_orig_trapwinch "$@"
      _rift_sync_cols_mark
    }
  else
    TRAPWINCH() {
      _rift_sync_cols_mark
    }
  fi
  # This first prompt: precmd_functions was already snapshotted, so emit A here.
  builtin printf '\e]133;A\a'
  _rift_osc7
  return $s
}

autoload -Uz add-zsh-hook add-zle-hook-widget 2>/dev/null
add-zsh-hook precmd _rift_bootstrap
