# Design review, December 2026

Three surfaces were reviewed screen by screen with invented data: the Agent Hub app (0.0.70, on an Android 15 emulator
at phone and tablet size), the site, and the output of `sesync`. This page has the choices that are the operator's, then
what the polish branches changed. The options are tracked in one issue, linked from each polish pull request.

## Where the redesign stood

The redesign that had started is the **machine page** (`docs/design/machine-page-v3.html` in the app's repository): flat
rows, line icons, a dot and a word for state, colour only for errors. It landed in 0.0.68 to 0.0.70 with the swipe menu,
the model picker and the diagrams panel. The home screen, the session header and the settings still have the look of the
app it was forked from. The polish and the options below follow the machine page.

## Choices

Nothing here is built into a branch to merge. Say a letter for each and it gets built.

### 1. Home screen

![Three home screens](home.png)

| Option | For | Against |
|---|---|---|
| A. Cards (today) | Nothing to do | Two styles in one app; a machine takes 98 dp; nothing says that an agent needs you |
| **B. Flat rows (recommended)** | One style; "1 needs you" on the first screen; no scrolling | The machine's menu moves from a visible button to a long press and the machine page |
| C. Agents first | The fastest way to the agent that asks | One more read per paired machine at start; machines move down |

### 2. Session header

![Three session headers](session.png)

| Option | For | Against |
|---|---|---|
| A. Two rows (today) | Every action is visible | The title is there twice when a session has one tab; chat or terminal is behind a long press |
| B. One row | 36 dp more for the chat | Git, New tab and the view switch are one tap further |
| **C. One row and a view switch (recommended)** | As B, and the switch between chat and terminal is visible | The title is shorter; Files is one tap further |

### 3. Light theme

The app is dark only. These are real screens: the same build with other colour values.

| B. Neutral | C. Paper |
|---|---|
| ![Neutral light theme](light-neutral.png) | ![Paper light theme](light-paper.png) |

| Option | For | Against |
|---|---|---|
| A. Dark only (today) | Nothing to do | Hard to read outdoors |
| **B. Follow the system, neutral light (recommended)** | Same greys, turned round; the terminal stays dark | Colours are fixed when the app starts (288 files import them), so a change of theme needs a restart, or a larger change; the logo needs its dark drawing |
| C. Follow the system, paper light | Warm, and close to the site's first design | A second identity next to the dark one; the accent turns green |

### Recommendation

1B, 2C, 3B, in that order. 1B and 2C finish the machine page's style in the two places that do not have it yet.

`gen.py` writes `home.html` and `session.html`. The screenshots are of those pages.

## What the polish changed

### The app (five branches in the agent-hub repository, each on top of the one before)

| Branch | What was wrong | Now |
|---|---|---|
| `phone/terminal-keys-above-keyboard` | With the keyboard open, the terminal's key row (Esc, Tab, arrows) and its last rows were hidden behind it, since 13 November | They rise with the keyboard |
| `phone/readable-status` | Every idle agent read "waiting", with a red dot, like the one agent that asked for an approval | "working", "needs you", "idle" |
| `phone/offline-and-empty-states` | An offline machine was called `host-1798030734647`; two fields of the new-agent sheet had no height; a tablet showed the machine page twice | A name, what to check and Try again; both fields; "No session open" |
| `phone/words` | "Open Orca on your computer, go to Settings, Mobile" | `sesync bridge pair` |
| `phone/touch-targets` | Terminal keys 25 dp tall, other targets 27 to 44 dp; settings titles at three heights; three button shapes | 48 dp, one title row, one shape |

![Machine page before and after](app-machine.png)
![Terminal with the keyboard open, before and after](app-terminal.png)
![Offline machine and new-agent sheet, before and after](app-states.png)
![Tablet, before and after](app-tablet.png)
![Settings, before and after](app-settings.png)

### The site (`site/polish`)

![Site before and after](site.png)

### The command line (`cli/readable-output`)

![Machines tab before and after](tui-machines.png)
