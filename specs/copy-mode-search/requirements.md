# Copy-mode search — requirements

## Problem

Copy mode can move by cells, lines and words, but there is no way to jump to a word in scrollback.
A tmux/vim user who knows `/pattern` has to page through history and move the cursor by hand.

## Users

| Who | What they need |
|---|---|
| tmux/vim copy-mode user | open `/`, type a word, and jump the copy cursor to matching scrollback text |

## Requirements

### R1 — Open the search prompt

WHEN a viewer presses `/` in copy mode
THE SYSTEM SHALL open a search prompt in the status/tab row without leaving copy mode or sending `/` to the pane.

### R2 — Search from the cursor

WHEN the viewer submits a non-empty search query
THE SYSTEM SHALL move the copy cursor to the first literal occurrence after the cursor, wrapping from the end of scrollback to the oldest line, and keep copy mode active.

### R3 — Repeat searches

WHEN the viewer presses `n` or `N` in copy mode after a query
THE SYSTEM SHALL move the copy cursor to the next or previous literal occurrence of that query, wrapping at the scrollback boundaries.

### R4 — Missing pattern

IF the submitted query or repeat finds no occurrence
THEN THE SYSTEM SHALL leave the copy cursor and copy mode unchanged and show `pattern not found` as a status-row notice.

### R5 — Prompt editing and cancellation

WHILE the search prompt is open
THE SYSTEM SHALL accept printable characters and Backspace, close without searching on Escape or Ctrl+C, and keep all typed text out of the pane.

### R6 — Privacy and output freeze

WHILE copy mode search is in use
THE SYSTEM SHALL keep the query, cursor and view private to the viewer and keep the pane's terminal output paused.

## Non-goals

| Not doing | Because |
|---|---|
| `?` backward prompt, `*`/`#` word-under-cursor search | the request is `/`; `N` covers reverse navigation |
| regex, smart-case or `ignorecase` options | literal case-sensitive matching matches vim's default `/` |
| incremental search, all-match highlighting or counted repeats | larger UI/protocol change not requested |
| matching a pattern split across soft-wrapped rows | search matches one terminal row's visible text at a time; add when wrapped-phrase search is requested |
| a new window chrome or separate search box | the existing status/tab row prompt overlay is reused |

## Open questions

| Question | Recommended answer | Decision |
|---|---|---|
| Does `/` wrap at the ends of scrollback? | Yes, like vim's default `wrapscan` | decided: yes |
| Does `/` include a match at the current cursor immediately? | No: start after the cursor and include the current match only after a full wrap | decided: yes |
| Is matching case-sensitive and literal? | Yes, literal substring; no regex or smart case | decided: yes |
| Which direction do `n` and `N` use? | `n` forward, `N` backward | decided: yes |
| What happens on an empty submission? | Close the prompt, send no search, stay in copy mode | decided: yes |
