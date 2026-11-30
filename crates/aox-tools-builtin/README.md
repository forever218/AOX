# aox-tools-builtin

Built-in filesystem, search, shell, todo, and question tools.
`register_builtins` adds `read_file`, `write_file`, `edit_file`, `list_dir`,
`glob`, `grep`, `todo_write`, `ask_user`, and `shell`. `ask_user` presents one
to four structured questions and fails closed with `QUESTION_UNAVAILABLE` when
no host answerer is attached.
