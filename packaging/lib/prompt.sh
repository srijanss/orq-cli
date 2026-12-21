# Questions for the installers, in the create-vite way: one question at a time, a default for each, arrow-key
# menus when `gum` is installed and numbered menus when it is not. Sourced by install.sh (and copied into
# dev-vm-setup). Every function sets the named variable; with ASSUME_DEFAULTS=1 (--yes) nothing is asked and the
# variable keeps its default.
#
#   ask_text   VAR "Question" "default"
#   ask_yes    VAR "Question" yes|no
#   ask_choice VAR "Question" "default" option...
#   ask_multi  VAR "Question" "default,list" option...     VAR gets a comma-separated list

ASSUME_DEFAULTS="${ASSUME_DEFAULTS:-0}"

_tty() { [ -r /dev/tty ] && [ -w /dev/tty ]; }
_gum() { [ "${NO_GUM:-0}" != 1 ] && command -v gum >/dev/null 2>&1 && _tty; }
_set() { printf -v "$1" '%s' "$2"; }
_say() { printf '%s\n' "$*" >/dev/tty; }

_need_tty() {
  if ! _tty; then
    echo "No terminal to ask in: run with --yes to take the defaults and saved answers." >&2
    exit 2
  fi
}

ask_text() {
  local var="$1" question="$2" default="$3" answer
  if [ "$ASSUME_DEFAULTS" = 1 ]; then _set "$var" "$default"; return; fi
  _need_tty
  if _gum; then
    answer="$(gum input --header "$question" --value "$default" </dev/tty)" || exit 130
  else
    printf '? %s [%s] ' "$question" "$default" >/dev/tty
    IFS= read -r answer </dev/tty || exit 130
    [ -n "$answer" ] || answer="$default"
  fi
  _set "$var" "$answer"
}

ask_yes() {
  local var="$1" question="$2" default="$3" answer
  if [ "$ASSUME_DEFAULTS" = 1 ]; then _set "$var" "$default"; return; fi
  _need_tty
  if _gum; then
    local flag="--default=false"
    [ "$default" = yes ] && flag="--default=true"
    if gum confirm "$flag" "$question" </dev/tty; then _set "$var" yes
    elif [ $? = 1 ]; then _set "$var" no
    else exit 130
    fi
    return
  fi
  local hint="y/N"
  [ "$default" = yes ] && hint="Y/n"
  while :; do
    printf '? %s (%s) ' "$question" "$hint" >/dev/tty
    IFS= read -r answer </dev/tty || exit 130
    case "${answer:-$default}" in
      y | Y | yes | Yes) _set "$var" yes; return ;;
      n | N | no | No) _set "$var" no; return ;;
    esac
  done
}

ask_choice() {
  local var="$1" question="$2" default="$3"
  shift 3
  if [ "$ASSUME_DEFAULTS" = 1 ]; then _set "$var" "$default"; return; fi
  _need_tty
  local answer
  if _gum; then
    answer="$(gum choose --header "$question" --selected "$default" "$@" </dev/tty)" || exit 130
    _set "$var" "$answer"
    return
  fi
  _say "? $question"
  local i=1 def_n=1 opt
  for opt in "$@"; do
    [ "$opt" = "$default" ] && def_n=$i
    _say "  $i) $opt"
    i=$((i + 1))
  done
  while :; do
    printf '  choose 1-%s [%s] ' "$#" "$def_n" >/dev/tty
    IFS= read -r answer </dev/tty || exit 130
    answer="${answer:-$def_n}"
    if [[ "$answer" =~ ^[0-9]+$ ]] && [ "$answer" -ge 1 ] && [ "$answer" -le "$#" ]; then
      _set "$var" "${!answer}"
      return
    fi
  done
}

ask_multi() {
  local var="$1" question="$2" default="$3"
  shift 3
  if [ "$ASSUME_DEFAULTS" = 1 ]; then _set "$var" "$default"; return; fi
  _need_tty
  local answer
  if _gum; then
    local args=(--no-limit --header "$question  (x or tab to tick, enter to go on)")
    [ -n "$default" ] && args+=(--selected "$default")
    answer="$(gum choose "${args[@]}" "$@" </dev/tty)" || exit 130
    _set "$var" "$(printf '%s' "$answer" | paste -sd, -)"
    return
  fi
  _say "? $question"
  local i=1 opt defs=() picked
  for opt in "$@"; do
    case ",$default," in *",$opt,"*) defs+=("$i") ;; esac
    _say "  $i) $opt"
    i=$((i + 1))
  done
  while :; do
    printf '  numbers, space-separated, or "none" [%s] ' "${defs[*]:-none}" >/dev/tty
    IFS= read -r answer </dev/tty || exit 130
    answer="${answer:-${defs[*]:-none}}"
    [ "$answer" = none ] && { _set "$var" ""; return; }
    picked=()
    local n ok=1
    for n in $answer; do
      if [[ "$n" =~ ^[0-9]+$ ]] && [ "$n" -ge 1 ] && [ "$n" -le "$#" ]; then picked+=("${!n}"); else ok=0; fi
    done
    if [ "$ok" = 1 ]; then
      _set "$var" "$(IFS=,; printf '%s' "${picked[*]}")"
      return
    fi
  done
}

# Whether a comma-separated list holds a value.
has() { case ",$1," in *",$2,"*) return 0 ;; esac; return 1; }

# Saved answers: plain KEY=value lines, offered as the defaults next time. Never a secret.
load_answers() {
  local file="$1" key value
  [ -f "$file" ] || return 0
  while IFS='=' read -r key value; do
    [[ "$key" =~ ^[A-Z_]+$ ]] || continue
    [ -n "${!key:-}" ] || _set "$key" "$value"
  done <"$file"
}

save_answers() {
  local file="$1" key
  shift
  mkdir -p "$(dirname "$file")"
  : >"$file"
  for key in "$@"; do printf '%s=%s\n' "$key" "${!key:-}" >>"$file"; done
}
