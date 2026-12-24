# Rift bash integration. Used as `bash --rcfile <this file>`; never edits user
# rc files. A --rcfile shell is not a login shell, so first emulate what a
# login shell would have read, then install the OSC 133 / OSC 7 hooks.

if [[ -r /etc/profile ]]; then source /etc/profile; fi
_rift_found=
for _rift_f in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
  if [[ -r $_rift_f ]]; then
    source "$_rift_f"
    _rift_found=1
    break
  fi
done
if [[ -z $_rift_found && -r $HOME/.bashrc ]]; then source "$HOME/.bashrc"; fi
unset _rift_found _rift_f

[[ $- == *i* ]] || return 0
[[ -t 1 ]] || return 0
[[ -n ${_RIFT_INTEGRATION_LOADED-} ]] && return 0
_RIFT_INTEGRATION_LOADED=1

_rift_osc7() {
  local LC_ALL=C str=$PWD out= c i h
  for (( i = 0; i < ${#str}; i++ )); do
    c=${str:i:1}
    case $c in
      [A-Za-z0-9/._~-]) out+=$c ;;
      # printf sign-extends bytes >= 0x80 on bash 3.2 ("%FFFFFFFFFFFFFFC3"): keep the low byte.
      *) printf -v h '%02X' "'$c"; out+="%${h: -2}" ;;
    esac
  done
  printf '\e]7;file://%s%s\a' "${HOSTNAME:-localhost}" "$out"
}

# Escape $1 into $REPLY for OSC 633;E: `\` -> `\\`, `;` and control chars -> `\xNN`.
_rift_escape() {
  local LC_ALL=C s=${1:0:8192} out= c h i
  if [[ $s != *[[:cntrl:]]* && $s != *\\* && $s != *\;* ]]; then
    REPLY=$s
    return
  fi
  for (( i = 0; i < ${#s}; i++ )); do
    c=${s:i:1}
    case $c in
      \\) out+='\\' ;;
      \;) out+='\x3b' ;;
      [[:cntrl:]]) printf -v h '\\x%02x' "'$c"; out+=$h ;;
      *) out+=$c ;;
    esac
  done
  REPLY=$out
}

# Runs FIRST in PROMPT_COMMAND: previous command finished (D), prompt starts (A).
# Before D, the exact command text (from history) goes out as OSC 633;E, so the
# block never depends on screen contents (PS2 "> " prompts, right prompts, ...).
_rift_precmd_first() {
  local s=$? ps=("${PIPESTATUS[@]}")
  _rift_pipestatus=("${ps[@]}")
  local ran=${_rift_cmd_started-0}
  _rift_in_prompt=1
  _rift_cmd_started=0
  # (HISTCMD is useless here: bash 3.2 reports 1 inside functions.) A new
  # history number means a new command was entered since the last prompt.
  local h num= cmd= re='^[[:space:]]*([0-9]+)\*?[[:space:]]+(.*)$'
  h=$(HISTTIMEFORMAT= builtin history 1 2>/dev/null)
  if [[ $h =~ $re ]]; then
    num=${BASH_REMATCH[1]}
    cmd=${BASH_REMATCH[2]}
  fi
  # If `promptvars` was disabled so PS0 could not arm `_rift_cmd_started`, fall
  # back to history advancement to detect that a command executed.
  if [[ $ran != 1 && ${_rift_has_ps0-0} == 1 ]] && ! shopt -q promptvars && [[ -n $num && $num != "${_rift_histnum-}" ]]; then
    ran=1
  fi
  if [[ -n ${_rift_prompted-} && $ran == 1 ]]; then
    if [[ -n $num && $num != "${_rift_histnum-}" ]]; then
      _rift_escape "$cmd"
      printf '\e]633;E;%s\a' "$REPLY"
    fi
    printf '\e]133;D;%s\a' "$s"
  fi
  _rift_histnum=$num
  _rift_prompted=1
  printf '\e]133;A\a'
  _rift_osc7
  return $s
}

# Runs LAST in PROMPT_COMMAND (after starship & co. rebuilt PS1): append B to
# PS1, and to the continuation prompt PS2 so multi-line input is tracked.
_rift_precmd_last() {
  local s=$? ps=("${PIPESTATUS[@]}")
  case $PS1 in
    *'133;B'*) ;;
    *) PS1=$PS1'\[\e]133;B\a\]' ;;
  esac
  case ${PS2-} in
    *'133;B'*) ;;
    *) PS2=${PS2-> }'\[\e]133;B\a\]' ;;
  esac
  # Re-sync `_rift_histnum` after user `PROMPT_COMMAND` hooks (which may run
  # `history -c; history -r` and renumber history entries).
  local h re='^[[:space:]]*([0-9]+)\*?[[:space:]]+'
  h=$(HISTTIMEFORMAT= builtin history 1 2>/dev/null)
  if [[ $h =~ $re ]]; then
    _rift_histnum=${BASH_REMATCH[1]}
  else
    _rift_histnum=
  fi
  _rift_in_prompt=0
  return $s
}

# Install PROMPT_COMMAND: always use the array form on bash >= 5.1 so bash
# natively saves and restores both `$?` and `PIPESTATUS` across elements.
if (( BASH_VERSINFO[0] > 5 || (BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] >= 1) )); then
  if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == "declare -a"* ]]; then
    PROMPT_COMMAND=(_rift_precmd_first "${PROMPT_COMMAND[@]}" _rift_precmd_last)
  elif [[ -n ${PROMPT_COMMAND-} ]]; then
    PROMPT_COMMAND=(_rift_precmd_first "$PROMPT_COMMAND" _rift_precmd_last)
  else
    PROMPT_COMMAND=(_rift_precmd_first _rift_precmd_last)
  fi
elif [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == "declare -a"* ]]; then
  PROMPT_COMMAND=(_rift_precmd_first "${PROMPT_COMMAND[@]}" _rift_precmd_last)
else
  PROMPT_COMMAND="_rift_precmd_first"$'\n'"${PROMPT_COMMAND-}"$'\n'"_rift_precmd_last"
fi

# C (output starts): PS0 is printed after Enter on a real command, before
# execution (bash >= 4.4). Arm `_rift_cmd_started=1` in-process via zero-fork
# parameter expansion so empty Enter / ^C never emit a phantom `133;D`.
if (( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4) )); then
  _rift_has_ps0=1
  PS0=${PS0-}'${PS0:$((_rift_cmd_started=1,0)):0}\e]133;C\a'
elif [[ -z $(trap -p DEBUG) ]]; then
  # bash < 4.4 has no PS0: mark C from a DEBUG trap. functrace makes the trap
  # fire inside subshells too, so `(exit 42)` / `(cd x; ls)` still get a C.
  _rift_debug() {
    [[ ${_rift_in_prompt-0} == 1 || -n ${COMP_LINE-} ]] && return 0
    [[ $BASH_COMMAND == _rift_precmd_* || ${FUNCNAME[1]-} == _rift_* ]] && return 0
    if [[ ${_rift_cmd_started-0} != 1 ]]; then
      _rift_cmd_started=1
      printf '\e]133;C\a'
    fi
    return 0
  }
  set -o functrace
  trap '_rift_debug' DEBUG
fi
