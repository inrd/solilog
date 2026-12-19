# Changelog

Notable changes to Solilog, newest first. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
the scheme in AGENTS.md ("Versions and releases").

## [Unreleased]

## [0.2.13] - 2026-12-19

### Added

- `solilog decision list` without an issue, label or project lists every
  decision in force, with where each is recorded; those on closed or
  archived issues and projects come last, marked as such. Ask an agent to
  review your decisions, and it looks for stale ones ("for now", already
  done) and proposes which to replace or withdraw.

### Changed

- The agent skill asks agents, before they hand an issue off for review, to
  check the open issues that depend on it. Where the finished work differs
  from what one of them expects, they add a note there saying what changed
  and what it means for that issue; its description stays as you wrote it.

## [0.2.12] - 2026-12-19

### Changed

- The agent skill asks agents to speak up when a request contradicts a
  decision, before starting, and ask which should change. When a decision
  is reversed or a fact turns out to be false, they also look for other
  work that relied on it, finished issues included, and file follow-ups.

## [0.2.11] - 2026-12-16

### Added

- `solilog issue order` puts several issues in the order given at once.
  Agents now order the issues they file together (setting up a project,
  splitting work), most pressing first, instead of leaving them in reverse
  creation order.

## [0.2.10] - 2026-12-13

### Added

- Works with [diffeon](https://github.com/inrd/diffeon), when it is
  installed. An agent that presented its change in diffeon hands the tour
  and the commits over with `request-review` (`--tour`, `--range`): the
  tour is shown with the receipt, as plain text, and "Review in diffeon"
  (in the review panel, or `solilog issue review-in-diffeon`) opens the
  change again with it.
- One verdict for both: approving in diffeon marks the issue done, and
  requesting changes sends it back to Todo with your comments in its
  notes, whether the review was opened from the issue or by the agent
  (`request-review --diffeon-review`). No second approval in Solilog.
- A diffeon tour opens with its issue: its title, description and the
  decisions that apply, before the agent's description. "Review in
  diffeon" adds it, and agents add it to a live review with
  `solilog issue tour`.

### Fixed

- The new-issue field no longer disappears under a label or project whose
  description and decisions fill the top half of the window.

## [0.2.9] - 2026-12-09

### Added

- Markdown in issue descriptions is colored: headings, emphasis, code,
  code blocks, quotes and the markup itself each get their own color, while
  the text stays as written. Themes set these colors under
  `colors.markdown`.

## [0.2.8] - 2026-12-01

### Added

- A settings page (`cmd-,`, or "Workspace: Open Settings" in the palette)
  showing the theme, the backup folder and the last backup, the keymap and
  themes files, the agent skill and the database in one place. Each
  setting is changed by its own command, so it can still be bound or run
  from the palette.
- Review can be turned off, one kind at a time, on the settings page or
  with `solilog settings set <setting> off`: agents' changes
  (`review.changes`), the triage of issues agents file (`review.triage`),
  finished work (`review.handoff`: an agent's `request-review` then closes
  the issue as done, keeping its receipt) and decisions agents record
  (`review.decisions`). Off, that kind of work counts as seen at once;
  what already waits for you stays until you handle it, and turning off
  the review of agents' changes offers to mark it all reviewed, so the
  Unreviewed view goes away. All are on by default, and agents can't
  change them.

### Changed

- "Issue: Mark All Reviewed" (`shift-r`) works outside the Unreviewed view
  too, on every unreviewed issue; in the view, still on the ones it lists.

## [0.2.7] - 2026-11-30

### Added

- Conditional edits, so an agent doesn't overwrite text you changed after it
  read the issue: issues have a `text_version` in `--json`, which changes
  whenever their title, description or checklist text does, and
  `solilog issue edit --if-text-version <token>` and `solilog checklist edit
  --if-text-version <token>` fail without writing anything when it no longer
  matches. The agent skill asks agents to use it when rewriting text.
- Long lists of decisions are folded to their first three, the last fading
  out. The chevron below them (or "Decision: Toggle Folded" in the palette)
  shows them all or folds them back, wherever decisions are shown; the
  choice is remembered.

### Fixed

- In text that wraps over several rows (a long paragraph in a description),
  the up and down arrows no longer get stuck at the start of a row, and the
  cursor at the start of a row is shown there rather than at the end of the
  row above.
- A project or label whose header is taller than the window (a long list of
  decisions) no longer pushes its issues out of reach: the header scrolls on
  its own, using at most half of the height, and the list keeps the rest.

## [0.2.6] - 2026-11-29

### Added

- Links: an issue can link to where its work lives, its branch, its pull
  request and other pages (`solilog link add SOL-12 fix/reverb-tail`, or a
  URL; a pull request URL is recognized as one). `issue show` and `issue
  context` list them (`links` in `--json`), and the open issue shows them
  under "Links": click one to open it, or to copy a branch's name. The agent
  skill asks agents to link the branch and pull request as soon as they
  exist.
- Backlinks: `issue context` lists the issues that mention it (`SOL-12`) in
  their description, checklist or notes (`mentioned_by` in `--json`), and
  the open issue shows them under "Mentioned in" in the app.
- Triage of issues agents file: an open issue an agent (or an unidentified
  CLI write) created waits for you until you accept or decline it, and
  agents leave it alone meanwhile (`issue ls --ready` leaves it out). Accept
  it by marking it reviewed (`r`, or "Accept" on the open issue); decline it
  with `cmd-shift-backspace` or "Decline", which cancels it with a note and
  keeps it, so agents searching closed issues don't file it again.
  `solilog issue decline SOL-12 [-m reason]` and `issue ls
  --awaiting-triage` do the same from the CLI (`awaiting_triage` in
  `--json`). The agent skill now asks agents to file what they find without
  asking first.

### Changed

- Reviewing goes faster: in the Unreviewed view (or a list filtered on
  triage, or on In Review alone), accepting, declining, approving or sending
  back the open issue opens the next one waiting for you, and goes back to
  the list when none is left.
- Notes are written like chat messages: `Enter` (or the new "Add note"
  button) adds the note and keeps the field ready for the next one, and
  `Shift-Enter` starts a new line. `cmd-enter` still works.
- Questions before deleting something, restoring a backup, withdrawing a
  decision or marking issues reviewed are dialogs with Cancel and confirm
  buttons, instead of a one-row list with a text field. Enter confirms and
  Escape cancels, as before; Tab or the arrow keys move between the buttons.
- The open issue has a side pane for its details: status, when and by whom
  it was created and last changed, projects, labels, links, attachments and
  dependencies. It scrolls on its own, leaving the main column to the
  description, decisions, checklist and notes. In a narrow window, its
  sections go below the description instead.
- The open issue's sections (decisions, attachments, dependencies,
  checklist, notes) are set apart by space and a rule, with the same header
  everywhere: title, count, and actions on the right.
- The open issue's main column is tighter: the description is as tall as
  its text, with room to write added only while you edit it; an issue in
  review shows who handed it off on a line of its own, no longer cut short
  by the buttons, and doesn't list the review request again under
  "Unreviewed changes". Nothing is struck through any more: finished
  checklist items are dimmed, and a mention of a closed issue ends with ✓
  (done) or ✗ (cancelled).
- The open issue's side pane can be resized: drag its left edge (the width
  is kept; double-click the edge to go back to the default). Its last line
  fades out while there is more to scroll to. A project or label is
  removed with the × on its chip, instead of a "Remove" button that opened
  a list, and changes you made say "by you" rather than "by user". A cut-off
  line under "Unreviewed changes" shows in full when you point at it.
- The window's title says what it shows: the open issue ("SOL-12 · Fix the
  reverb tail — Solilog"), the archive, or the list's view, project or
  label, in the title bar and in the system's window lists.
- The open issue's header says "Saving…" while your edits wait to be saved
  and "Saved" for a moment after, instead of a permanent "Saved as you
  type".
- The issue list is easier to scan: the description, attachment, checklist
  and waiting markers sit in columns at the end of each row, lined up from
  row to row, and each one says what it means when you point at it. The
  status filter names each status on hover and shows the name of the ones
  you picked, and a collapsed section says how many issues it hides
  ("Backlog 3 hidden").

### Fixed

- An open issue with notes, a receipt or a review no longer scrolls past
  its end into empty space (or stops short of it) in wide windows.
- The "In Review" status icon's dot is centered on non-retina displays.
- An edit an agent (or the CLI) made to an open issue's title or
  description while you were typing in it is no longer lost when your text
  is saved over it: it's kept in the issue's history, and the open issue
  says so, with a button to the history. Replacing text someone else wrote,
  checklist items included, always keeps a revision of it now.
- The open issue no longer closes on a database error other than the issue
  being deleted; the error is shown instead.

## [0.2.5] - 2026-11-26

### Added

- Decisions: standing statements on an issue, label or project ("Keep the
  v1 API; breaking changes wait for 2.0") that agents read before starting
  work there. A label's decisions apply to its sublabels and their issues,
  a project's to its issues. `solilog decision add|list|replace|withdraw`
  manages them; `issue context` and `where` include those that apply.
  Decisions are never edited: replacing or withdrawing one keeps it. One an
  agent records or withdraws is marked unreviewed until you confirm it. In
  the app, they show with the open issue and in the label's or project's
  header.

- Full-text search: `solilog search <words>` finds issues by their title,
  description, checklist items and notes, best matches first (words match
  as prefixes, ignoring case and accents; `"quoted words"` as a phrase).
  `--include-closed` searches done, cancelled and archived issues too. In
  the app, `cmd-f` (`ctrl-f`) searches every issue as you type and opens
  the one you pick.
- Catching up on changes: `solilog issue activity` without an issue lists
  the changes on every issue, and takes `--since` (a time, a date or an
  age like `2h`), `--by` / `--not-by` an actor, `--here` and `--limit`.
  `solilog issue ls --since` lists the issues changed since then.
- `issue ls --compact --json` rows have `archived`.
- An `SSE` theme, inspired by early-2000s desktops: a bold blue title bar
  with rounded buttons, beige surfaces and a light blue sidebar. Theme files
  can use its title bar with `"titlebar": "luna"`, and draw the bars above
  the issue list and open issue in their `surface` color with
  `"toolbars": "surface"`.
- `solilog issue edit` can change the status, labels, projects and
  dependencies too (`--status`, `--add-label`, `--remove-label`,
  `--add-to-project`, `--remove-from-project`, `--add-dependency`,
  `--remove-dependency`), together with the title and description in one
  go: all the changes are made, or none. `solilog issue create` takes
  `--depends-on`.
- Labels and projects can be mapped to the folders where their code lives,
  so agents working in a repository find its issues: `solilog label
  add-path acme/reverb .` (or `project add-path`, and "Add Path…" in the
  sidebar's menu). A folder belongs to one label or project, and folders
  inside it belong to it too unless mapped themselves. `solilog where` tells
  which one the current folder belongs to; `solilog issue ls --here` and
  `solilog issue create --here` use it. Paths under your home folder are
  saved as `~/…`, so they still work after restoring a backup on another
  machine; folders missing on this machine are kept and marked "missing".
  A project's header shows its paths, and a label now has a header too, with
  its issue count and paths; click a path to show it in Finder.

### Fixed

- Label tags on the highlighted or selected issue row get a filled background,
  and its checklist and unreviewed badges switch to the row's text color when
  the accent doesn't stand out, so they stay readable on strong highlights.
- The mouse wheel scrolls an open issue again, all the way to its end and no
  further.
- The window can no longer be shrunk below 600×400, where its content stopped
  fitting.

## [0.2.4] - 2026-11-25

### Added

- Themes: switch between built-in themes (`Dark`, `Light`, `8086`, `MMX`, `SSE2`,
  `SSE2 Dark`) with "Workspace: Set Theme", or add custom JSON themes in
  `~/.config/solilog/themes/` (hot-reloaded on save; see `docs/THEMES.md`).
- Hovering a cropped issue title, checklist item, sidebar entry, project name,
  or picker item now shows the full text in a tooltip.

### Fixed

- Long wrapped descriptions (and note drafts) in the issue detail no longer
  shrink below their text and leak into the sections below when the window is
  wider than the issue body.
- Issue ids from SOL-100 on no longer wrap onto two lines in the issue list,
  the archive and an issue's dependencies: the id column widens to fit the
  longest id.
- The out-of-date agent skill note on the CLI now appears at most once a day
  (and can be silenced with `SOLILOG_NO_SKILL_HINT=1`, used by the release and
  demo scripts).

## [0.2.3] - 2026-11-23

### Added

- Review handoff: an agent that has finished an issue hands it to you with
  `solilog issue request-review`, which sets the new In Review status and
  adds a receipt to its notes: a summary, the checks it ran (pass or fail),
  and the commits and files it changed. Open the issue to see the receipt,
  then approve it (`cmd-enter`; it becomes done) or send it back to Todo with
  a note (`cmd-backspace`); also from the list, the context menu, or
  `solilog issue approve` / `send-back`. Issues in review come first in the
  list and are left out of `--ready`. The agent skill now has agents hand
  work off this way instead of asking in chat before closing.

- Notes on issues: a worklog of timestamped entries, each showing who wrote
  it, apart from the description and the checklist. Write and read them below
  the checklist of an open issue (`n`, then `cmd-enter` to add), or with
  `solilog note add`, `note ls` and `note rm`. `solilog issue context` includes
  them, and the agent skill tells agents to log progress and handoffs there
  instead of rewriting descriptions. Notes can't be edited; a note can be
  deleted by you or by the agent that wrote it.

- `solilog issue ls --compact --json` returns lightweight issue summaries
  (`id`, `title`, `status`, `labels`, `projects`, `checklist_progress`,
  `waiting_on`, `unreviewed`, `updated_at`), omitting descriptions, full
  checklists, attachments and authorship details so large listings stay small.
- Mark all unreviewed issues as reviewed at once in the Unreviewed view
  ("Issue: Mark All Reviewed", `shift-r`, header button, or
  `solilog issue review --all`).

### Changed

- The "Unreviewed" view now stays pinned in the sidebar even when empty,
  showing "Nothing to review." when there are no unreviewed changes.

### Fixed

- Opening a database whose directory is blocked by a sandbox (such as macOS
  Seatbelt) now reports a permission/sandbox access error instead of a
  misleading `File exists (os error 17)` error.
- Checklist items and the new-item field no longer disappear or stop responding
  to clicks when the window is wider than the issue body.
- The back button, issue id, author, and archived badge in the issue detail
  header now have spacing between them.

## [0.2.2] - 2026-11-21

### Added

- `solilog issue context <id>` (with `--json`) bundles an issue together with
  its projects, `depends_on` issues, and any `SOL-n` issues referenced in its
  description in one call.
- Authorship, change log and review tracking: every write records who made
  it (`user` in the app, `cli` by default on the CLI, or `--actor` /
  `SOLILOG_ACTOR`, e.g. `claude:fix-auth`) on revisions, issue text fields,
  checklist items and a per-issue activity log (`solilog issue activity`).
  Non-user writes mark an issue unreviewed until cleared ("Issue: Mark
  Reviewed", `r`, `solilog issue review`). Filter for unreviewed changes
  (`f u`, `g u`, sidebar "Unreviewed", `issue ls --unreviewed`); open issues
  show an unreviewed changes banner and subtle authorship marks on
  agent-written text.
- `solilog skill install` now supports Antigravity (`--agent antigravity`,
  detected via `~/.gemini/antigravity` and installed to
  `~/.gemini/config/skills/solilog/`).

## [0.2.1] - 2026-11-18

### Added

- Dependencies between issues: an issue can depend on others that must be
  finished first ("Issue: Add Dependency", `b`; `shift-b` removes one;
  `solilog issue add-dependency SOL-12 SOL-7`). An open issue is waiting
  while one of them is open (a clock in the list), and ready once none is.
  The open issue lists what it depends on and what depends on it. Filter
  by "ready" (`f t`, `issue ls --ready`) or "waiting" (`f w`,
  `--waiting`). Nothing changes a status by itself, and a cycle of
  dependencies is refused.

### Fixed

- The end of a long description no longer runs into the sections below it
  (attachments, checklist) when the window is wider than the issue's text.

## [0.2.0] - 2026-11-17

### Added

- Before a new version upgrades the database, it backs it up ("before
  upgrade to …" in the backup list), and that backup is kept at least 90
  days.
- macOS: "Workspace: Install Command Line Tool" in the command palette puts
  the `solilog` command on the PATH (`/usr/local/bin`) and installs the agent
  skill, for an app that wasn't installed with `make install`.
- When a new version of the app starts, it updates the agent skill wherever
  an older version installed it (and says so in the footer). It doesn't
  install the skill where it isn't, or touch a skill Solilog didn't write.
- Undo and redo in text fields: `cmd-z` / `cmd-shift-z` (`ctrl-z` /
  `ctrl-shift-z` or `ctrl-y` on Linux). Typing is undone a word at a time;
  a paste, a cut or deleting a selection is a step of its own. Switching to
  another issue, or a change made elsewhere (e.g. from the command line),
  starts a new history.
- "Project: Create" in the command palette, and a + next to the sidebar's
  Projects heading, create a project and show it.
- A header above the issue list shows the project it lists: its name, its
  status (click to change it) and how many of its issues are closed.
- A project's default labels can be added and removed in the app: in the
  project header, or with "Project: Add Label" and "Project: Remove Label".
- An issue keeps the earlier text of its title, description and checklist
  items (deleted items too), whether changed in the app or from the command
  line, so text overwritten by mistake can be brought back: `shift-h` (or
  "Issue: Show History") in the app, `solilog issue history` and
  `solilog issue restore` on the command line. Edits less than 10 minutes
  apart share one revision, except edits that remove much of the text;
  older revisions are thinned out over time.
- A project's description is in its header, edited in place and saved as
  you type, like an issue's ("Project: Edit Description"). A long one shows
  its first lines until you edit it.

### Changed

- Project descriptions are cleaned up like issue descriptions when saved
  (trailing spaces and blank lines at both ends are dropped, indentation is
  kept).

### Fixed

- Linux (Wayland): the window has a title, so GNOME's window list
  shows "Solilog" instead of an empty name.

## [0.1.0] - 2026-11-15

### Added

- Desktop app (macOS, Linux) and `solilog` command line over one local SQLite
  database, usable at the same time.
- Issues with a status, a description, a checklist and file attachments;
  archiving, multiple selection and a user-defined order within each status.
- Hierarchical labels with colors, projects with a status and default labels,
  and saved views.
- Everything is a command: command palette, rebindable keys in
  `~/.config/solilog/keymap.json`, reloaded as it changes.
- `--json` output on every CLI command, for scripts and AI agents, and a
  built-in agent skill (`solilog skill install`).
- Automatic backups of the database and attachments, with restore.
