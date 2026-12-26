# Your own settings go here. Updates never touch this file.
HISTFILE=~/.zsh_history
HISTSIZE=10000
SAVEHIST=10000
setopt hist_ignore_dups share_history interactive_comments
bindkey -e
bindkey '^[[H' beginning-of-line '^[[F' end-of-line '^[[3~' delete-char
bindkey '^[[1;5C' forward-word '^[[1;5D' backward-word
autoload -Uz compinit && compinit
zstyle ':completion:*' menu select
if [[ $TERM == dumb ]]; then
  unsetopt zle prompt_cr prompt_sp
  PROMPT='%n@%m:%~$ '
else
  PROMPT='%F{green}%n@%m%f:%F{blue}%~%f%# '
  source /usr/share/zsh-autosuggestions/zsh-autosuggestions.zsh
  source /usr/share/zsh-syntax-highlighting/zsh-syntax-highlighting.zsh
fi

alias ls='eza --icons=always --group-directories-first'
