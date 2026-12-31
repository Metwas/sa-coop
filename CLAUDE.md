# SA Co-op

Two-player (or more) co-op for GTA San Andreas PC, **1.0 US exe only**: a server, a launcher GUI and a DLL injected into the game. Written in Rust. The owner plays it with their brother, each on their own PC, on Linux through Proton.

`README.md` is the user guide and `docs/how-it-works.md` explains how sync, mods and side missions work. The pictures in `docs/` are real captures of two games with made-up names: keep it that way. This file is for whoever works on the code: rules, traps, and where things stand. Update "Where things stand" when that changes.

## Crates

| Crate | What it is |
|---|---|
| `protocol` | Messages, reliable UDP, snapshot interpolation (`interp.rs`), story types (`story.rs`) |
| `gamedata` | Readers for the game's files; models, handling, wheels, sounds, mods |
| `server` | UDP loop: relays, decides seats, car owners and the story host; traffic, pedestrians |
| `launcher` | egui app (binary `sa-coop`); 3D previews in `viewer.rs` and `gpu.rs` |
| `client-hook` | The in-game DLL, 32-bit Windows |
| `injector` | Starts the game with the DLL |

In `client-hook`: `game.rs` has addresses, accessors, opcodes and `Cmd` (runs script commands); `mem.rs` patches and detours; `sync.rs` is the per-frame sync; `story.rs` + `sync/linked.rs` are linked missions; `sync/shop.rs` + `garages.rs` are mod shops, garage doors and the mod menu's spawned cars; `menu.rs` + `hud.rs` are the F7 menu.

## Build and check

```bash
./build.sh                                                   # everything into dist/; needs i686-w64-mingw32-gcc
cargo check -p client-hook -p injector --target i686-pc-windows-gnu   # type-checks the DLL, no mingw needed
cargo test --release -p protocol -p gamedata -p server       # (gamedata takes 90 s without --release)
cargo test --release -p launcher                             # GPU previews against the software reference
```

- A plain `cargo build` or `cargo test` skips `client-hook` and `injector`: always run the check above after touching `protocol` or the DLL.
- Two dead-code warnings in `client-hook` (`ai_target`, `Spare`) are old.
- Tests that need the game's files pass silently when no install is found, so green doesn't prove they ran.
- `SA_MODELS=<dir of .dff/.txd pairs>` makes the launcher's `real_characters` test run; `SA_DUMP=<dir>` saves the pictures as raw RGBA.
- Server tests use fixed UDP ports (`tests/story.rs`: 17931-17935). Give new ones unused ports.
- In-game log: `<game>/sa-coop/client.log`. Launcher log: `~/.config/sa-coop/launcher.log`.

## Rules

- **Bump `PROTOCOL_VERSION`** (`protocol/src/lib.rs`, now 20) when any message changes. All players and the server then need the new build.
- Addresses are for 1.0 US. Check what's at a hook site before patching it, and leave the feature off if it isn't what's expected.
- `Detour` turns itself off to call the original function. Never hold a lock across a call into the game: hooks can re-enter.
- Game text functions keep the pointer they're given: pass memory that stays put (`keep_text` in `story.rs`).
- Files from players and mods are untrusted: parsers bounds-check and return `None`, never panic.
- Commit messages: a short plain-English title, then why.

## Releases

Set `version` in `Cargo.toml`, build (for `Cargo.lock`), commit, then `git tag v0.5.0 && git push origin main v0.5.0`. `.github/workflows/release.yml` tests, builds and publishes it, and launchers offer it as an update (`launcher/src/update.rs`).

- The launcher finds updates in the release's `latest.json`. The repo has to stay public for that.
- An update replaces the four files in `dist/` together. The DLL and injector reach the game's folder when the game is next started.
- Only a launcher with the other three files beside it can update itself. To try one out, make a debug build and set `SA_COOP_UPDATE_URL` to a local `latest.json`.
- `install.sh` builds the source it's in, so an old checkout puts an old version back: `git pull` first.

## Linked story missions

**Design:** only the *story host's* game runs `main.scm` story missions; the others mirror it. Two copies of a mission script would drift apart, since scripts depend on random numbers, timing and local peds.

- The server picks the host: the first to join, remembered by name so they get it back, but never swapped during a mission. Sent as `ServerMsg::StoryHost`.
- **Gate:** a hook on `CanPlayerStartMission`. Partners are always refused story triggers. The host is refused until everyone is within `MARKER_SLACK` (3 m) of the marker, or presses **Y**. Triggers without a marker (phone calls) aren't held back.
- Side activities are exempt, by script name: `SIDE_THREADS` and `SIDE_MISSIONS` in `client-hook/src/story.rs`. If a side job is wrongly blocked or mirrored, or a story mission isn't, look there first.
- **State** (blips, markers, who's waited for): unreliable snapshots, at most 4 a second. **Events** (start, end, texts, cutscenes, follow): reliable, numbered from 1 and put in order by `InOrder`.
- **Mission peds** are the host's. Copies count the damage we do and send it back (`OwnedPedHit`).
- **Mission cars** become shared vehicles pinned to the host (`ShareVehicle`), even with an NPC at the wheel.
- A partner running a mission of their own ignores the mirror until it's over.
- With nobody else online, the game behaves as normal.

**Known limits:** only the host can complete objectives, and only the host's death fails the mission; only the host's save moves on (partners get the money); timers, counters, mission weapons, pickups, help boxes, fades and scripted cameras outside cutscenes aren't mirrored; the host skipping a cutscene skips it for all.

The approach was learned from [Karimov-Akbar/sa-coop](https://github.com/Karimov-Akbar/sa-coop) (MIT; mainly `src/client/features/story/missions/Missions.cpp`), which targets the same exe. Keep the credit in `story.rs` and the README.

## 3D previews

- `Picture` (`gamedata/src/model.rs`) describes a model as a `Scene` (fixed geometry and textures), a `pose` (matrices) and a `camera`. `launcher/src/gpu.rs` draws that with wgpu; `Picture::render` draws the same in software, only as the tests' reference. **Change one, change the other.**
- egui 0.38 / wgpu 30, on egui's own device. Pictures are `Rgba8Unorm` and blended in gamma space, as the game does. Depth is reversed (1 is near).
- After changing a model's paint or parts, call `Turntable::redraw()`. Textures are reused by `Arc` identity.
- It repaints every frame only while the window has focus.

## Where things stand (2026-12-31)

Version 0.5.0, protocol 20. `features/mission-sync` is merged into `main`.

- **Linked missions:** played in two real games on one PC, on Drive-By (`sweet4`): waiting at the marker, the start, the cutscene and skipping it, texts, target blips, mission people and car, moving along with the host, failing. The owner and their brother have since passed it on two PCs. **Not tried:** a cutscene left to finish, shooting mission people, a partner riding in a mission car, a partner who isn't CJ.
- Special characters (Sweet, Ryder...; models 290-299) are slots each game fills for itself, so `OwnedPed::special` says who it is and the partner loads them into a slot of its own (`story_character`). Asking the game for a model with no file hangs it for good: `load_model` and `request_model` check `has_file`.
- Another player's CJ can be built while we're in a car, if we're CJ too. Someone else driving still sees the stand-in (a Grove member) until they stop and get out.
- **Custom skins** go into special character slots 9 to 6 (`OUR_SLOTS`), never 10: five missions load Big Smoke into 10, and a player whose skin was there turned into him. `custom_model` also checks who's really in the slot.
- **Players out of range** (300 m): the server only sends their map position, so `moved_on` takes their ped and car away instead of leaving them where last seen.
- **Traffic** stops for what's in its way, on both sides: the server along the car's route (`protocol/src/road.rs`, `traffic::give_way`), the client for things only it knows of (`room_ahead`), which it then reports with `TrafficHeld`. `traffic_stops_for_what_is_in_the_road` simulates it; `SHOW=1` prints each crash. Cars do queue behind someone who stays standing in Grove Street.
- **Same cars for everyone:** parking places that take any car get an agreed one (`road::parked_car`), and a car's extra parts are picked with the dice seeded by its id (`with_same_luck`). A parked car that one player shares can still have other extra parts for the rest.
- **Mod shops** (`sync/shop.rs`): the driver's game says so when it's in one of the three interiors, with its camera; riders, mission partners and anyone on foot within 60 m of the door watch along. What the game fits or sprays is read off the car (`share_changes`) and sent as `TuneVehicle`. Tried in two games on *Cesar Vialpando* (`sweet6`), coming back out included: paint job, side skirts, wheels, riding and on foot. **Not tried:** the dance after it, Transfender and Wheel Arch Angels.
- **Garage doors** (`garages.rs`): whoever's game is doing something with a door leads and the others' follow; a mission's own garages follow the host. Tried with a Transfender and the `sweet6` garage, also when the partner's save has it locked. **Not tried:** spray shops, safehouse garages.
- **Hijacks in two steps:** `EnterRequest { hijack }` only gets a go-ahead (`Player::hijacking` in the server; the car waits). The seat changes hands with `ClientMsg::Hijacked`, sent when the driver is really being pulled out. Until then nobody else hears of it. From inside the car it happens at once.
- **Seats:** compare the seat they're really in (`seat_in`), not just the car. The game ignores a passenger's F, so we swallow it and do it ourselves (`update_f_key`). J is `NextSeat`.
- **Copies on foot** (`steer_remote_ped`): the game walks them, with a far-off goal, and small position steps keep them on the spot. They get the empty set of reactions (`no_reactions`): without it a stolen car or a gunshot frightens them and they run off. Measured in two games: typically 0.13 m off, at most 1 m (it was 0.6 and 5.6).
- **Leaving a mod shop while riding:** wait until the car is outside before showing the outdoors (`watch_shop`). The shops have doorways of their own (`CARMOD1`-`3`), and the game takes anyone standing there with interior 0 back inside. The timeline doesn't blend between places more than 40 m apart (`JUMP`).
- **Task orders:** the game has room for 128 (`room_for_task` in `game.rs`) and writes outside the table without checking when it's full: that was the crash at 0x571a00. `Cmd::run` leaves out orders that don't fit.
- **GPU previews:** match the software renderer on nine character skins. Not looked at on real vehicles, nor in the real window.

Next:

1. Compare both PCs' `client.log`s after a mission, lines mentioning `story`.
2. The mission's title ("Drive-By") only shows for the host: the trigger script prints it before the mission starts, when `story_speaks` is still false.
3. Look at several vehicles in the Vehicles tab, windows especially.
4. Fix what that turns up, then consider the limits above (objectives for either player, timers).
5. Traffic: the owner has seen a car that's been hit drive off differently on the two screens. `TrafficHeld` should help with that; check whether it still happens.
