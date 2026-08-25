# pokepet

Animated Pokemon pets that live in your terminal. Sprites walk freely across the screen while you work — no new window, no alternate screen, just your current terminal.

```
pokepet add        # open picker → choose a Pokemon → it appears immediately
pokepet stop       # remove all pets
```

> **The gap:** `krabby` shows static Unicode art. `vscode-pokemon` shows animated pixel sprites — but only inside VS Code. **pokepet** brings that same animation to any terminal.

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
| Behaviour | Pets turn around on their own, and stop to face you — the pack's idle art is front-facing |
| Placement | Four anchors including right-hand corners, with an offset to tune the area |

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
git clone https://github.com/n-parisi/pokepet
cd pokepet
cargo install --path . --locked
```

On Windows, build in a terminal that supports ANSI escape sequences (Windows Terminal or VSCode terminal). The legacy `cmd.exe` prompt does not support the rendering.

---

## Usage

### Add a pet

Open the interactive TUI picker (recommended):

```bash
pokepet add
```

Or add directly by name or Pokedex number:

```bash
pokepet add pikachu
pokepet add 25
pokepet add eevee --shiny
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
pokepet                               # start the daemon for the saved party
pokepet add [name|number] [--shiny]   # add a pet (no args = open the picker)
pokepet pick                          # open the picker explicitly
pokepet set <name|number> [--shiny]   # replace the whole party with one Pokemon
pokepet status                        # show current party
pokepet remove <n>                    # remove the nth pet shown by `status`
pokepet pokemon                       # list all 493 available Pokemon
pokepet reset                         # wipe the party
pokepet config [key] [value]          # show or change settings
pokepet stop                          # stop the daemon and clear pets from the screen
```

`stop` leaves the saved party alone, so a later `pokepet` brings the same team
back. Use `reset` to actually wipe it.

### Settings

```bash
pokepet config                        # show every setting and where they are stored
pokepet config speed                  # show one setting
pokepet config speed 0.5              # set one; a running daemon restarts itself
```

| Key | Default | Range | Effect |
|---|---|---|---|
| `speed` | `1.0` | 0.02–5.0 | Pace multiplier. `1.0` is ~1.2–3.2 columns/second; `0.05` is a barely-there crawl |
| `movement` | `free` | `free`, `ground` | `free` bounces around the play area; `ground` walks its floor, left and right only |
| `size` | `10` | 4–40 | Sprite width in cells. Height is derived from the terminal's cell aspect so sprites stay square |
| `depth` | `3` | 1–6 | `ground` mode only: how many rows deep the walkable strip is, so a party stands at varying depths instead of in one line. `1` pins everyone to a single line |
| `anim` | `1.0` | 0.1–3.0 | How busy the legs look. The walk cycle is driven by distance walked, so it already slows down with `speed`; this scales it further |
| `anchor` | `bottom` | `bottom`, `top`, `bottom-right`, `top-right` | Which part of the terminal the pets keep to |
| `offset` | `0` | −40–40 | Full-width anchors: rows in from the edge. Right-hand anchors: columns added to the band's half-width |

Settings live in `$XDG_CONFIG_HOME/pokepet/config.toml`, defaulting to
`~/.config/pokepet/config.toml` — including on macOS, since a file you edit by
hand does not belong in `~/Library/Application Support`. Editing it directly
works just as well as the `config` command; the daemon reads it at startup.
A file that fails to parse is never silently overwritten: `pokepet config <key>
<value>` refuses rather than replacing your settings with defaults.
An existing `petcli` config file and data directory — the name this project
shipped under before — are moved into place automatically on first run.

```toml
[pets]
speed = 1.2
movement = "ground"
size = 8
depth = 1
anim = 0.2
anchor = "bottom-right"
offset = -10
```

### Placing the pets

`bottom` and `top` use the full width and spend `offset` on rows, so
`bottom` + `offset = 2` keeps a party two rows clear of your prompt and
`top` + `offset = 1` tucks them under the first line of output.

`bottom-right` and `top-right` instead confine pets to a band against the right
edge — half the terminal wide — and spend `offset` on that band's width:

| `offset` | Band on a 100-column terminal |
|---|---|
| `0` | right 50 columns |
| `-20` | right 30 columns |
| `20` | right 70 columns |

The band never gets narrower than one sprite or wider than the terminal, and it
does not move the pets off their edge: a `bottom-right` party still walks the
floor.

Timings are specified in seconds and converted using the daemon's frame rate,
so changing the frame rate cannot silently rescale how often pets stop or turn.

---

## How it works

`pokepet` spawns a background daemon that re-opens the current terminal directly (`/dev/tty` on Linux/macOS, `CONOUT$` on Windows). Each frame:

1. Cursor position is saved with `\x1b7` (DECSC)
2. Each pet's previous sprite is withdrawn — its placement is deleted, or in
   placeholder mode its cells are blanked
3. All pets are drawn at their new positions, one image per animation frame
4. Cursor is restored with `\x1b8` (DECRC)

Your shell prompt and typing are completely unaffected. Pets bounce off all four terminal edges using a 2D velocity walker (think DVD screensaver). Terminal size is queried live via `TIOCGWINSZ` so resizing is handled correctly.

The daemon is managed via a PID file next to the saved party — `~/.local/share/pokepet/daemon.pid` on Linux, `~/Library/Application Support/pokepet/daemon.pid` on macOS, `%APPDATA%\pokepet\daemon.pid` on Windows. `pokepet stop` sends `SIGTERM` on Unix or runs `taskkill /F /PID` on Windows, then removes the file.

---

## Renderer detection

The terminal is *asked*, not guessed. `pokepet` sends the Kitty graphics support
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

Override with `POKEPET_RENDERER=kitty`, `iterm2`, or `unicode`.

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

**Nothing is ever taken down before its replacement is up.** A placement that is
withdrawn and re-made each frame leaves a gap, and the terminal is free to
composite a frame inside it — visible as an occasional flash. So a moving pet is
one placement command per frame and nothing else, and a frame swap places the
new image *first*, retiring the old one after.

**Full-screen programs make the terminal forget our sprites.** Clearing the
screen (`ED 2`), switching to the alternate screen, or a full reset all free the
image *data* in Ghostty, not just the placements — every placement afterwards
answers `ENOENT`, and a background process cannot read that reply without
stealing the shell's input. Measured against Ghostty 1.3.1, with the daemon's
own placement pattern:

| What the program does | Placements that failed |
|---|---|
| full-screen text repaint | 0 |
| scroll-region churn | 0 |
| clear scrollback (`ED 3`) | 0 |
| clear screen (`ED 2`) | **all of them** |
| alternate-screen switch | **all of them** |
| full reset (`RIS`) | **all of them** |

So the daemon watches who owns the terminal — `tcgetpgrp` against the pgid of
the shell that started it, two syscalls and no reading from the tty. At a prompt
it stays frugal: upload each frame once, then place. While another program is in
the foreground it *armors* every frame, sending the pixels with the placement as
a single `a=T` transmit-and-display, which cannot fail because the store was
wiped. When the terminal comes back to the shell, everything is re-sent in one
burst, since whatever just exited may have cleared on its way out.

`POKEPET_DEBUG=1` writes `daemon.log` to the data directory, including a
once-a-second account of the escape stream:

```
traffic/s: placements=150 deletes=35 transmits=10 bytes=28616 pets=5 armored=false
```

At 30 fps with five pets that is one placement per pet per frame, deletes only
where an animation frame actually changed, and ~29 KiB/s of terminal traffic.
Armored, the same five pets cost a PNG per pet per frame — roughly 20× the
bytes, paid only while a full-screen program is on screen.

---

## Known gaps

**Gen 5–9 walk animation** — The vscode-pokemon pack only covers Gen 1–4. PokeAPI has animated sprites for Gen 5 but only a single-direction loop, not a walk/idle split. Gen 6+ have no animation at all in any freely-licensed pack.

**Sprites overwrite text under tmux** — see *Why tmux needs a different
placement strategy*. Outside tmux nothing is overwritten.

**A pet can still blink inside a full-screen program** — armor covers the
placements the daemon makes, but a program that repaints the exact cells under a
sprite between two of our frames wins that cell for up to 33ms. Nothing is
dropped for longer than one frame.

**Scrolling still moves sprites** — placements are anchored to cells, so output
scrolls them upward with the text. They are re-placed every frame at 30fps,
which keeps them visible and roughly in place during a flood of output, but the
protocol has no viewport-pinned placement to ask for.

**No true fork** — The daemon is launched via `Command::new(current_exe())` with a hidden `--daemon` flag rather than `fork(2)`. An extra `pokepet` process will appear in `ps` (Linux/macOS) or Task Manager (Windows).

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
├── config.rs           config file (toml, ~/.config/pokepet/)
└── error.rs            PokepetError (thiserror)
```

---

## Credits

pokepet began as a port of [draytht/cli-pokemon](https://github.com/draytht/cli-pokemon)
and is a derivative work of it. The terminal-integration half was rewritten to
get pixel-exact graphics working under Ghostty and tmux; the Pokemon half is
still largely upstream's.

| Area | Origin |
|---|---|
| Kitty/Ghostty graphics renderer | rewritten here |
| tmux passthrough layer | rewritten here |
| Terminal capability probe | rewritten here |
| Walker / animation system | rewritten here |
| Configuration and placement system | rewritten here |
| Pokedex data | substantially upstream |
| Sprite fetching | substantially upstream |
| Party / state model | substantially upstream |
| Evolution and interaction sim | substantially upstream |
| ratatui picker | substantially upstream |

Sprites come from [jakobhoeg/vscode-pokemon](https://github.com/jakobhoeg/vscode-pokemon)
— that pack is the source of every Gen 1–4 animation here, and of the idea.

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

Dual licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your
option. Upstream `cli-pokemon`, from which this project is derived, was
published under the same dual license.
