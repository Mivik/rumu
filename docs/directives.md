# Directives

What a session is set to do: the **goal** it works towards, the **mode** it
works in, and the **task list** it keeps. The user sets the first two; the
model keeps the third.

All three are kept beside the session in the journal, so a restart brings
them back.

## The goal

`/goal <text>` gives the session a goal. It reaches the model as a section
of the system prompt, so it stays in mind through the whole conversation,
including after a compaction. That is the point of it: the goal is the one
thing that should survive the conversation being summarized away.

- `/goal` with no argument shows the current goal and changes nothing.
- `/goal clear` (or `off`, or `none`) removes it.
- Setting a goal replaces the old one; there is only ever one.

The goal is the user's own words. rumu does not rewrite it.

## The mode

`/plan` puts the session in plan mode; `/plan` again leaves it, and
`/plan on` / `/plan off` say which way it goes.

In plan mode the model works out what to do and says it out: it reads the
files and runs the commands it needs to know the answer, but it changes
nothing. The tools that would change something (`write`, `edit`, `delete`)
are refused, and the refusal says why. The refusal holds everywhere: a
`code` script cannot write its way around it, and neither can a sub-agent,
because the mode belongs to the session and the sub-agent runs in it.

The mode is the session's, not the branch's: every branch of a session works
the same way.

## The task list

The model keeps a task list with the `todo` tool: the steps of the work it
is doing, each one pending, in progress or done. It sends the whole list
every time: the list it sends replaces the one before, so the tool never has
to work out what changed.

The list belongs to the branch that wrote it. A sub-agent's list is its own
and never overwrites the main line's.

A list with nothing left to do is dropped: once every item is done (or the
model sends none), it is cleared instead of standing there finished, so the
next piece of work starts from a clean one.

Like the goal, the list is in the system prompt, so it survives a
compaction: it is what the user watches to see where the work stands.

## Where they show

- The **goal** shows as a chip near the conversation, with the session's
  other standing facts. It can be changed or cleared from there.
- The **mode** shows as a badge while it is on, so the user always knows the
  session is proposing rather than doing.
- The **task list** shows as a checklist, with the items that are done
  counted.
- A `todo` call is an ordinary tool row in the conversation.
