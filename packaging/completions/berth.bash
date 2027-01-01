# bash completion for berth
_berth() {
  local cur="${COMP_WORDS[COMP_CWORD]}"
  local commands="ping ls window zoom broadcast restart duplicate swap-pane move-pane agents working usage new profiles layout close-workspace new-tab split rename-workspace select-workspace group-create group-rename group-color group-delete focus-pane close-pane close-surface rename move-tab save send send-key read notify agent-register agent-set agent-ack agent-usage inbox report wait mute hooks skills hook run events snapshot active schema"
  if [[ $COMP_CWORD -eq 1 ]]; then
    COMPREPLY=( $(compgen -W "$commands" -- "$cur") )
  elif [[ "${COMP_WORDS[1]}" == "window" || "${COMP_WORDS[1]}" == "layout" || "${COMP_WORDS[1]}" == "hooks" || "${COMP_WORDS[1]}" == "skills" || "${COMP_WORDS[1]}" == "hook" ]]; then
    COMPREPLY=( $(compgen -W "list new quick select close update save open install print all claude opencode copilot cmd gemini cursor amp" -- "$cur") )
  else
    COMPREPLY=( $(compgen -W "--json --workspace --pane --cwd --name --provider --level --body --limit --timeout --until --direction --off --scrollback --max-bytes" -- "$cur") )
  fi
}
complete -F _berth berth
