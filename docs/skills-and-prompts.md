# Skills and Prompt Templates

Skills follow the Agent Skills `SKILL.md` frontmatter format (`name`,
`description`, optional `disable-model-invocation`). Discovery covers
`<agent-dir>/skills`, `<cwd>/.dipi/skills`, `~/.agents/skills`, ancestor
`.agents/skills`, and explicit `--skill` paths. Available skills are injected as
XML `<available_skills>` into the system prompt; `/name [args]` loads the skill's
full instructions as a user message (the skill's own name is the command; the old
`/skill:<name>` form is no longer accepted). Slash completion shows skill entries as
`name [skill]`; if a skill collides with a built-in command the built-in wins, while a
skill takes precedence over a prompt template with the same name. Prompt templates also expand `/name args` with
`$1`, `$@`, `$ARGUMENTS`, `${N:-default}`, `${@:N:L}` placeholders.
