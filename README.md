# petcli

Animated Pokemon pets that live in your terminal. Sprites walk freely across the screen while you work — no new window, no alternate screen, just your current terminal.

```
petcli add        # open picker → choose a Pokemon → it appears immediately
petcli stop       # remove all pets
```

> **The gap:** `krabby` shows static Unicode art. `vscode-pokemon` shows animated pixel sprites — but only inside VS Code. **petcli** brings that same animation to any terminal.

---

## Features

| Feature | Detail |
|---|---|
| Animated sprites | Idle + walk GIFs from 32×32 pixel art, animated by the app itself |
| Pixel-exact | Integer nearest-neighbour scaling, drawn 1:1 — the terminal never resamples |
| Smooth motion | Sub-cell pixel offsets, so pets glide instead of hopping cell to cell |
| Two renderers | Kitty graphics protocol (pixel-perfect) · Unicode half-blocks (universal fallback) |
| Full Gen 1–4 | 493 Pokemon via the vscode-pokemon sprite pack, shiny included |
| Gen 5+ fallback | PokeAPI animated sprites (Gen 5 Black/White) · static PNG otherwise |
| Shiny variants | `--shiny` flag or `s` inside the picker — animated for Gen 1–4 |
| TUI picker | Searchable list with live sprite preview, filterable by generation |
| Multi-pet | Up to 6 pets, each with its own independent 2D bouncing walker |
| Background daemon | Detached process, PID-managed, lives inside your current terminal session |
| Cursor-safe | Cursor position never moves — uses DECSC/DECRC save/restore each frame |
| Non-destructive | Outside a multiplexer, sprites float *above* your text and erase without touching it |
| tmux-aware | Graphics are wrapped in DCS passthrough and positioned with Unicode placeholders |
| Configurable | Speed, sprite size, and free-roam vs walking the bottom — see [Settings](#settings) |
| Behaviour | Pets turn around on their own, stop to idle, and stand at varying depths |
| Prompt-aware | With shell integration, pets walk below your prompt and follow it down the screen |

---

## Platform support

| Platform | Status | Notes |
|---|---|---|
| Linux | Full | Primary development target |
| macOS | Full | All features work — macOS is Unix |
| Windows | Supported | Uses `CONOUT$` for TTY, `taskkill`/`tasklist` for process management |

**Terminal requirements by platform:**

- **Linux / macOS** — any terminal (Kitty, Alacritty, WezTerm, Ghostty, iTerm2, etc.)
- **Windows** — Windows Terminal (recommended), or any VT-100-capable terminal; Kitty renderer requires Windows Terminal with GPU rendering enabled

---

## Install

**Requirements:** Rust stable toolchain, internet on first run.

```bash
git clone https://github.com/draytht/cli-pokemon
cd cli-pokemon
cargo install --path . --locked
```

On Windows, build in a terminal that supports ANSI escape sequences (Windows Terminal or VSCode terminal). The legacy `cmd.exe` prompt does not support the rendering.

---

## Usage

### Add a pet

Open the interactive TUI picker (recommended):

```bash
petcli add
```

Or add directly by name or Pokedex number:

```bash
petcli add pikachu
petcli add 25
petcli add eevee --shiny
```

### Picker controls

| Key | Action |
|---|---|
| `↑` / `↓` or `j` / `k` | Move selection |
| `/` | Search by name |
| `Tab` | Cycle generation filter (All → Gen 1 → 2 → 3 → 4) |
| `1` `2` `3` `4` `a` | Jump to a generation filter directly |
| `s` | Toggle shiny preview |
| `Enter` | Add selected Pokemon and exit |
| `q` / `Esc` | Quit without adding |

### All commands

```bash
petcli                               # start the daemon for the saved party
petcli add [name|number] [--shiny]   # add a pet (no args = open the picker)
petcli pick                          # open the picker explicitly
petcli set <name|number> [--shiny]   # replace the whole party with one Pokemon
petcli status                        # show current party
petcli remove <n>                    # remove the nth pet shown by `status`
petcli pokemon                       # list all 493 available Pokemon
petcli reset                         # wipe the party
petcli config [key] [value]          # show or change settings
petcli shell-init [zsh|bash]         # print shell integration for `anchor = prompt`
petcli stop                          # stop the daemon and clear pets from the screen
```

`stop` leaves the saved party alone, so a later `petcli` brings the same team
back. Use `reset` to actually wipe it.

### Settings

```bash
petcli config                        # show every setting and where they are stored
petcli config speed                  # show one setting
petcli config speed 0.5              # set one; a running daemon restarts itself
```

| Key | Default | Range | Effect |
|---|---|---|---|
| `speed` | `1.0` | 0.02–5.0 | Pace multiplier. `1.0` is ~1.2–3.2 columns/second; `0.05` is a barely-there crawl |
| `movement` | `free` | `free`, `ground` | `free` bounces around the play area; `ground` walks its floor, left and right only |
| `size` | `10` | 4–40 | Sprite width in cells. Height is derived from the terminal's cell aspect so sprites stay square |
| `depth` | `3` | 1–6 | `ground` mode only: how many rows deep the walkable strip is, so a party stands at varying depths instead of in one line. `1` pins everyone to a single line |
| `anim` | `1.0` | 0.1–3.0 | How busy the legs look. The walk cycle is driven by distance walked, so it already slows down with `speed`; this scales it further |
| `anchor` | `bottom` | `bottom`, `top`, `prompt` | Which edge the pets belong to. `prompt` keeps them below your shell prompt — see below |

Settings live in `$XDG_CONFIG_HOME/petcli/config.toml`, defaulting to
`~/.config/petcli/config.toml` — including on macOS, since a file you edit by
hand does not belong in `~/Library/Application Support`. Editing it directly
works just as well as the `config` command; the daemon reads it at startup.
A file that fails to parse is never silently overwritten: `petcli config <key>
<value>` refuses rather than replacing your settings with defaults.

```toml
[pets]
speed = 0.1
movement = "ground"
size = 10
depth = 1
anim = 0.5
anchor = "prompt"
```

### Keeping pets off your prompt

`anchor = bottom` puts pets exactly where your prompt usually sits. `top` moves
them out of the way entirely. `prompt` is the good one: pets walk in the empty
space *below* the prompt and follow it down the screen as you run commands.

That needs the shell to say where its prompt is, which is one line in your rc:

```bash
eval "$(petcli shell-init zsh)"    # or: bash
```

The hook asks the terminal for the cursor row on each prompt (CPR, `ESC[6n`),
adds the height of your prompt so multi-line prompts like starship's report
their *last* line, and writes the number to a small per-terminal file that the
daemon reads twice a second. No polling of your shell, no wrapper process.

Without the hook, `prompt` behaves like `top`. It also falls back to `top`
whenever the prompt has reached the bottom of the screen and there is genuinely
no room underneath it.

---

## How it works

`petcli` spawns a background daemon that re-opens the current terminal directly (`/dev/tty` on Linux/macOS, `CONOUT$` on Windows). Each frame:

1. Cursor position is saved with `\x1b7` (DECSC)
2. Each pet's previous sprite is withdrawn — its placement is deleted, or in
   placeholder mode its cells are blanked
3. All pets are drawn at their new positions, one image per animation frame
4. Cursor is restored with `\x1b8` (DECRC)

Your shell prompt and typing are completely unaffected. Pets bounce off all four terminal edges using a 2D velocity walker (think DVD screensaver). Terminal size is queried live via `TIOCGWINSZ` so resizing is handled correctly.

The daemon is managed via a PID file next to the saved party — `~/.local/share/petcli/daemon.pid` on Linux, `~/Library/Application Support/petcli/daemon.pid` on macOS, `%APPDATA%\petcli\daemon.pid` on Windows. `petcli stop` sends `SIGTERM` on Unix or runs `taskkill /F /PID` on Windows, then removes the file.

---

## Renderer detection

The terminal is *asked*, not guessed. `petcli` sends the Kitty graphics support
query (`a=q`) followed by a primary-DA sentinel and waits for the reply, wrapping
the query in tmux passthrough when it is running in a pane. One round trip
answers both questions that matter: does the terminal draw images, and does
anything we emit actually reach it? Environment sniffing
(`$KITTY_WINDOW_ID`, `$GHOSTTY_RESOURCES_DIR`, `$TERM_PROGRAM`) is only the
fallback for when there is no tty to talk to — those variables leak in both
directions once tmux is involved.

| Terminal | Renderer |
|---|---|
| Kitty, Ghostty, WezTerm | Kitty graphics protocol, cursor-positioned placements |
| Any of those inside tmux | Kitty graphics protocol, Unicode-placeholder placements |
| iTerm2, Warp, Tabby | iTerm2 inline images |
| Alacritty, Terminal.app, anything that does not answer | Unicode half-blocks (`▀`) with ANSI 256-color |

Override with `PETCLI_RENDERER=kitty`, `iterm2`, or `unicode`.

### Why tmux needs a different placement strategy

tmux parses an APC string (`ESC _ … ESC \`) as a *title-setting* sequence, so a
raw graphics command written to `/dev/tty` in a pane is swallowed whole — the
sprite never appears and the base64 payload turns up in `#{pane_title}`.
Wrapping it in DCS passthrough (needs `set -g allow-passthrough on`) gets the
bytes to the real terminal, but placement then breaks in a subtler way: tmux
defers syncing the real cursor, so a passed-through "place at the cursor"
command lands wherever tmux last painted and every pet piles up in the same
wrong spot.

Under tmux the sprite is therefore positioned with Kitty's Unicode
placeholders: the image is transmitted through passthrough, and its position is
carried by ordinary text cells (`U+10EEEE` plus row/column combining marks, the
image id encoded in the foreground colour) that tmux lays out itself. Positions
are then exact by construction. The tradeoff is that those cells are real text,
so sprites overwrite whatever they walk across. Outside tmux, placements float
above the text and cost it nothing.

---

## Sprite sources

Sprites are fetched on first use and cached under `sprites/` in the data
directory, alongside a `CACHE_VERSION` marker: a cache written by an older
build is discarded rather than trusted, because nothing would ever re-fetch a
wrong sprite once it was on disk.

| Generation | Source |
|---|---|
| Gen 1–4 | [jakobhoeg/vscode-pokemon](https://github.com/jakobhoeg/vscode-pokemon) — `default_*_8fps.gif` / `shiny_*_8fps.gif`, idle + walk |
| Gen 5 | PokeAPI Black/White animated sprites |
| Gen 6–9 | PokeAPI static PNG |

Walk frames play while a pet is moving; the idle animation plays during the
breathers it takes between walks.

Folder names in the pack come from the pokedex table, never from the game-sim
data file — that one only carries Gen 1, and asking it for #157 yields the
*string* `"#157"`, which turned every Gen 2–4 URL into a 404 and silently
served PokeAPI's Black/White artwork instead. Sixteen species also need an
explicit mapping, because the pack disambiguates forms (`nidoran_female`,
`burmy_plant`, `shellos_west`) and spells two in camelCase (`mimeJr`,
`porygonZ`).

Which source a sprite came from decides which way it faces: the pack draws
Pokemon facing right, PokeAPI's face left, so the mirror is applied against the
artwork's own orientation rather than a fixed assumption.

### How a sprite reaches the screen

These are 32×32 pixel-art GIFs (a few legendaries are 64×64). Anything other
than whole-number scaling ruins them, so:

1. The GIF frame is scaled by an **integer factor**, nearest-neighbour — with
   16×34px cells and `size = 12`, a 32px sprite goes up 6× to 192px.
2. It is PNG-encoded and transmitted once per image id.
3. It is placed **without** the `c`/`r` cell-box keys, so the terminal draws it
   at exactly one image pixel per screen pixel and never resamples.
4. Position is a cell plus a sub-cell pixel offset (`X=`/`Y=`), so pets glide
   instead of hopping a whole character cell at a time.

The previous pipeline resized every frame to 48px and let the terminal fit that
into the cell box: two non-integer resamples (1.5× then ~3.3×), which is what
made the artwork look soft and lumpy.

**Why not the protocol's own animation?** Kitty can play a GIF for us, but its
animation runs on the terminal's clock. The walk cycle here advances with
distance walked, which is what stops a slow pet from flailing in place, and that
needs frame-by-frame control. Uploading each frame as a still image also works
on terminals that implement only the base protocol, Ghostty included.

---

## Known gaps

**Gen 5–9 walk animation** — The vscode-pokemon pack only covers Gen 1–4. PokeAPI has animated sprites for Gen 5 but only a single-direction loop, not a walk/idle split. Gen 6+ have no animation at all in any freely-licensed pack.

**Sprites overwrite text under tmux** — see *Why tmux needs a different
placement strategy*. Outside tmux nothing is overwritten.

**Clearing the screen drops the terminal's image store** — a placement made
afterwards answers `ENOENT`. A background process cannot safely read replies
from the tty, so instead one image is re-sent per frame on rotation: everything
is back within about a second of a `clear`, at the cost of a small amount of
steady escape traffic.

**Scrolling still moves sprites** — placements are anchored to cells, so output
scrolls them upward with the text. They are re-placed every frame at 20fps,
which keeps them visible and roughly in place during a flood of output, but the
protocol has no viewport-pinned placement to ask for.

**No true fork** — The daemon is launched via `Command::new(current_exe())` with a hidden `--daemon` flag rather than `fork(2)`. An extra `petcli` process will appear in `ps` (Linux/macOS) or Task Manager (Windows).

**Single terminal session** — The daemon is tied to the TTY of the terminal that launched it. Closing the window kills the daemon. There is no way to reattach.

**Party cap** — Hard-coded at 6 (mirrors the Pokemon game limit). Raising it is a one-line change in `src/state/pet.rs`.

---

## Architecture

```
src/
├── cli/
│   ├── mod.rs          clap command definitions (Set, Add, Status, Pokemon, Stop)
│   └── commands.rs     command handler implementations
├── animation/
│   └── walk.rs         2D bouncing walker — per-pet, independent velocity
├── renderer/
│   ├── detect.rs       capability probe (asks the terminal, then env fallback)
│   ├── kitty.rs        Kitty graphics renderer: direct + placeholder placement
│   ├── tmux.rs         DCS passthrough, pane visibility, tmux detection
│   └── unicode.rs      half-block Unicode renderer (▀, ANSI 256-color)
├── sprite/
│   ├── fetch.rs        HTTP fetch + local disk cache (vscode-pokemon → PokeAPI)
│   ├── sheet.rs        SpriteSheet: idle + walk frame sequences
│   └── gif.rs          GIF decoder using `gif` + `gif-dispose`
├── state/
│   ├── persist.rs      JSON party save/load, XDG paths, PID file path
│   ├── pet.rs          Pet struct (species_id, shiny, alive)
│   └── pokedex.rs      static table of all 493 Pokemon names + gen_of() helper
├── tui/
│   ├── run.rs          daemon launcher + stop logic (spawn self, PID file)
│   ├── daemon.rs       main render loop (PetActor per pet, DECSC/DECRC, /dev/tty)
│   └── picker.rs       ratatui TUI picker (search, gen tabs, async sprite preview)
├── config.rs           config file (toml, ~/.config/petcli/)
└── error.rs            PetcliError (thiserror)
```

---

## References

- [jakobhoeg/vscode-pokemon](https://github.com/jakobhoeg/vscode-pokemon) — sprite source and the original inspiration; this project replicates that animation style in a raw terminal
- [Kitty graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/) — pixel-level image rendering via APC escape sequences
- [PokeAPI/sprites](https://github.com/PokeAPI/sprites) — Gen 5 animated and static fallback sprites
- [ratatui](https://ratatui.rs) — TUI framework used for the picker
- [crossterm](https://github.com/crossterm-rs/crossterm) — cross-platform terminal control (cursor, color, raw mode)
- [gif-dispose](https://crates.io/crates/gif-dispose) — correct GIF frame compositing (handles disposal methods that plain `gif` ignores)

---

## License

MIT OR Apache-2.0
