# SA Co-op

A co-op multiplayer mod for **GTA San Andreas**, written in Rust.

| Piece | What it does |
|---|---|
| `sa-coop` (launcher GUI) | Pick a character (any base-game ped or CJ with custom clothes), browse LAN servers or a master server list, host a server, and launch the game. |
| `sa-coop-server` | Headless dedicated server. The launcher can also host one in-process. |
| `sa_coop_client.dll` | The in-game client, injected into `gta_sa.exe`. Syncs players, vehicles and traffic, and handles seats and hijacking. |
| `sa-coop-injector.exe` | Starts `gta_sa.exe` suspended, loads the DLL, then resumes it. On Linux it runs through Proton. |

## Features

- **Character select**: every ped from `data/peds.ide`, plus CJ. CJ's clothes, haircuts, hats, glasses and other accessories come from the stock `shopping.dat` items, chosen per body part.
- **Native animations**: remote players are real game peds driven by the game's own tasks (go-to-coord at walk, run or sprint; enter car as driver or passenger; leave car). The engine's normal locomotion, door, climb-in and car-jack animations play, with no puppeted anims.
- **Seats**:
  - **Tap F** near a vehicle: the server gives you the driver seat if it's free, otherwise the first free passenger seat.
  - **Hold F** (about 0.45 s): hijack the driver seat. The driver (a player or a traffic NPC) is dragged out with the native jack animation. A hijacked player gets an "X hijacked your ride!" message.
  - The game's built-in F behaviour is suppressed on foot, so the server is the only authority on who sits where.
- **Server-run traffic**: the server loads the game's road graph (`data/Paths/NODES*.DAT`, about 30k nodes) and drives traffic along real lanes. It brakes for cars and players ahead and slows for corners. Every client sees the same cars. Local traffic, local peds and police are turned off on clients.
- **Vehicle sync**: the driver's client is authoritative. Other clients steer the car toward the extrapolated state using velocity and yaw rate, so suspension, wheels and collisions stay physical.
- **LAN browser**: UDP broadcast discovery on ports 7777–7786, plus manual `ip:port` entry.
- **Master server**: a server started with *Master* ticked can host the **co-op side-mission campaign** (off by default; start the server with `--missions` to turn it on). It tracks mission state and objectives for everyone, and saves progress to `campaign.json`. It also accepts registrations from other servers on UDP 7790, and the launcher can query it for a server list.
- **Co-op missions** are defined in `missions.json`, which is written to the server's data folder on first run. Step types: `Reach` (any or all players), `AllInVehicle`, `AllInSameVehicle`, `Survive`, `EnterVehicle` and `DeliverVehicle`. Optional time limit.
  Missions can list `vehicles` (key, model, pos, heading, colors). The server spawns each one for every player when the mission starts, and they are normal synced cars: seats and hold-F hijacking work. Destroying one fails the mission, and empty ones are removed afterwards. Example (built-in "Grove Street Delivery"):
  ```json
  "vehicles": [{ "key": "greenwood", "model": 492, "pos": [2505.0, -1680.0, 13.3], "heading": 90.0, "colors": [59, 59] }],
  "steps": [
    { "text": "Get in the Greenwood.", "goal": { "type": "EnterVehicle", "vehicle": "greenwood", "all": true } },
    { "text": "Deliver it to Unity Station.", "goal": { "type": "DeliverVehicle", "vehicle": "greenwood", "pos": [1760, -1900, 13.5], "radius": 15 } }
  ]
  ``` Walk into a mission marker (blip plus sphere) to start one for the whole server.

## Story missions together

One game runs the story: the first player to join the server is the **story host**, and gets it back after a lost connection. Everyone else's game doesn't start story missions of its own while they're connected.

- **Starting:** the host's mission starts when everyone's at the marker. Until then both sides are told who's missing. The host can press **Y** to start at once, which brings the others over.
- **During:** the others see the host's mission: titles and dialogue, map blips and markers, cutscenes, and the mission's people and cars, which they can shoot, drive and ride in. When the mission moves the host somewhere else, they come along.
- **Ending:** passed or failed, it ends for everyone, and the others get the same money.
- **Side activities** (taxi, races, gyms, schools, save points) stay each player's own.

Everyone needs the same version of the mod. What the link does is logged in `sa-coop/client.log` in the game folder, on the lines that mention `story`.

The approach follows [Karimov-Akbar/sa-coop](https://github.com/Karimov-Akbar/sa-coop) (MIT), which targets the same version of the game.

## Requirements

1. **gta_sa.exe 1.0 US.** The Steam copy is "v3.0" (`gta-sa.exe`, 5,971,456 bytes), which has a different memory layout. Like SA-MP and MTA, this mod targets 1.0 US. Run a San Andreas downgrader so the game folder contains a **`gta_sa.exe` of 14,383,616 bytes**. The launcher's Settings tab shows which version it detects, and the DLL refuses to patch any other version.
2. Build tools (Linux):
   ```bash
   sudo apt install build-essential gcc-mingw-w64-i686
   curl https://sh.rustup.rs -sSf | sh     # if Rust isn't installed
   ```

## One-step install (Linux + Steam)

```bash
./install.sh
```

The script installs the compiler, mingw and Rust; finds the Steam copy; downgrades
"NewSteam R2" (global or German) to v1.0 US; builds the mod; and installs it.
The patch archive's SHA-256 is pinned and every output file is MD5-checked before
anything is replaced. Originals go to `<game>/backups/`, and Steam's *Verify integrity of game files*
puts everything back. To set up another PC, copy this folder over and run the same command.

## Build and run

```bash
./build.sh
./dist/sa-coop
```

In the launcher:

1. **Settings**: check the game folder and Proton version (your Steam install is detected automatically), then click *Install mod files*.
2. **Character**: pick CJ (and clothes) or any ped.
3. **Host**: start a server (*Master* ticked lets other servers register with it), then click *Join my server*.
   Or **Play**: scan the LAN, double-click a server.
4. In game, start a **New Game** or load a save made *after* downgrading. Saves from the Steam version crash 1.0. That's a downgrade limitation, not the mod: the save points into the Steam `main.scm`. Sync begins once you're in the world.

Dedicated server:

```bash
./dist/sa-coop-server --name "My Server" --port 7777 \
    --game-dir "~/.steam/steam/steamapps/common/Grand Theft Auto San Andreas"
# --free-roam                 not a master
# --missions                  run the co-op side missions (master only)
# --register-with HOST[:7790] list this server on a master
```

Open UDP and TCP **7777** (and UDP **7790** on a master) in your firewall for LAN or internet play.

## Layout

```
crates/protocol     wire messages + small reliable-UDP layer (bincode)
crates/gamedata     peds.ide / vehicles.ide / shopping.dat / NODES*.DAT readers, exe version detection
crates/server       server loop, seat arbitration, traffic sim, missions, master registry (+ e2e test)
crates/launcher     egui launcher + Proton launch
crates/client-hook  in-game DLL: hooks, SCM opcode executor, sync
crates/injector     process launcher / DLL injector
```

## Status

**Tested here:**
- Unit tests for protocol and data parsing, run against the real game files.
- An end-to-end test with simulated clients over UDP: discovery, join, state relay, tap to enter, deduplicating a parked car that two players found, passenger seats, hijack with ejection, a full car being denied, traffic streaming, and mission start and step progress.
- The server loads the real road graph.
- The launcher GUI starts.
- The DLL and injector compile for `i686-pc-windows-gnu`.

**Not tested in the running game yet.** The DLL relies on well-known 1.0 US addresses, collected in one place in `crates/client-hook/src/game.rs`: the `CGame::Process` call site, `CPad::UpdatePads`, `CRunningScript::ProcessOneCommand`, the pools and struct offsets. It also relies on standard SCM opcodes. If something misbehaves, `sa-coop/client.log` in the game folder is the first place to look.

**Known limits and next steps:**
- Other players who chose CJ appear to you as a Grove Street gang member (FAM1). Showing a second, fully clothed CJ needs multi-`CPlayerPed` engine patches (SA-MP-level work). Your own CJ shows your clothes.
- Weapons, aiming, shooting and damage are not synced yet. Remote peds are invulnerable on your machine.
- There's no in-game chat input yet. Chat and system messages appear as help text.
- Story missions (see below): only the story host can complete objectives like "go to the marker" or "get in the car", mission timers and pickups don't show for the others, and only the host's save moves on.

## How sync works

- **Interpolation:** every player and car update carries the sender's clock time. Other players are shown about 110 ms in the past, blending smoothly between real updates, the same way GTA Online does it. If updates stop, they keep moving for at most 250 ms. The server forwards each update the moment it arrives.
- **Car ownership:** every player car has one owner whose game simulates it. That's the driver, or for an empty car, the nearest player within 150 m. Ownership only switches when someone is at least 8 m closer. The owner sends the car's state 10 times a second while it moves and every 2 s at rest, and everyone else follows. So a parked car you bump moves on everyone's screen.
- **Hits are decided by the shooter:** if your bullet, swing, rocket or car hits another player's copy in your game, that's a hit, and their game applies the damage. Their copy's shots in your game can't hurt you.
- **Rockets, grenades, molotovs and tear gas** are sent as events and launched in every game at once.
- **Jumps, falls, climbs, knockdowns and deaths** are sent as actions and played on the copy at the real position.
- **Cars:** the owner's health, burst tyres and explosion show for everyone. Damage you do to someone else's car goes to its owner.
- **Mod shops:** when someone drives into Transfender, Loco Low Co. or Wheel Arch Angels, whoever's riding along, doing the mission with them or standing near the door sees the shop too, and the parts and paint as they're picked. On foot, **Y** stops watching. Resprays are shared as well.
- **Garage doors** open and close together for everyone.
- **Wanted level:** when a nearby player's wanted level goes up, yours rises to match. Each game spawns its own police.
- **Time and weather** follow the lowest-numbered player. The menu's Time and Weather options change it for everyone.
- **Repair:** every 5 s the server sends who sits where and which cars exist. Clients fix seats and remove ghost cars.

## Chat and saving

- **T** opens chat. Enter sends; Esc, or Backspace on an empty line, cancels.
- **F5** saves to save slot 8 (on foot, not during a mission). The game also autosaves there about 8 s after each mission ends. It's also in the F7 menu under World.

## Super powers

Turn them on in **F7 → Super powers**. They work on foot:
- **1:** fly. **W/A/S/D** steers toward where the camera looks, **Space** goes up and **Shift** goes down. Press **1** again to land. You don't take fall damage while flying or for a few seconds after.
- **2:** energy blast at the crosshair. It explodes on what it hits. Charging first makes the explosion bigger (small, grenade, then rocket).
- **3:** hold to charge. You glow with a golden aura, and holding it while flying makes you fly faster.
- **4:** dash about 15 m forward.
- **Sprint:** super speed. **Jump:** super jump.

Other players see your aura and your flight, and your blasts fly and explode on their screens too. Explosions hurt whoever is caught in them.

## Character preview

The launcher's Character tab shows your character in 3D, read from your own game files: drag to turn, scroll to zoom, double-click to reset. Parts of CJ left on "(default)" show his starting clothes; in the game he wears whatever your save has. `sa-coop --character` opens straight to this tab.

## Vehicles and vehicle mods

The launcher's Vehicles tab shows every vehicle in 3D. Choose its colours, paint job, parts, wheels and performance, give it a name and **Save to garage**, then spawn it in the game from F7 → garage. Click a car under My garage to see it as saved and change it.

**Custom vehicles:** drop a San Andreas vehicle mod (.zip, .7z, .rar, or its .dff and .txd) on that tab. Each takes the place of a normal vehicle; if its files are named after one it's used straight away, otherwise choose which. Changes take effect the next time the game starts.

- Mods live in `<game>/sa-coop/vehicles/` and are packed into `sa-coop/vehicles.img`, which the mod has the game read before its own archives. The game's files aren't changed: untick a mod, or start the game without SA Co-op, and the normal vehicle is back.
- Models that would crash the game (no collision data, missing wheels, wrong kind of vehicle) are refused. If one still causes crashes, untick it.
- Only the look changes: handling, tuning parts and colours are the replaced vehicle's. Other players get it from the server (below).

## Wheels

Detailed wheels of our own, next to the game's, in the Vehicles tab and the in-game menu (F7, Tune my vehicle, Wheels): mud terrain, beadlock and all-terrain (which grip off-road), and five-spoke, multi-spoke, mesh and deep dish, each in three rim sizes. **Wheel size**, **width** and **stance** work on any car's wheels; bigger ones lift it. Quads take the same ones, plus ATV knobblies (36 wheels in all). Motorbikes and bicycles have their own: motocross, trail, sport and cruiser, with size and width but not stance. Everyone playing needs this version to see them. The models are made by `crates/gamedata/src/wheels.rs`.

## Engine sounds

Put `.wav` files in a vehicle mod's folder, or in `<game>/sa-coop/sounds/<vehicle>/` (e.g. `sounds/infernus/`) for a vehicle that isn't modded; or drop them on the Vehicles tab with the vehicle showing. Name them `idle`, `rev`, `accel`, `cruise` or `decel` (`sanchez_idle.wav` works too); anything missing stays standard. One file called `engine` does for all but `decel`. Sound packs laid out by bank number (`Bank_041/sound_001.wav`) are understood.

They're picked up whenever you start the game from the launcher, and shared through the server like other mods. They work for cars and motorbikes. Keep them to a few seconds: the game has little room, so long or high-quality files are cut down.

## Handling

Vehicles tab, pick a vehicle, **Handling**. Start from a preset or move the sliders (the tick is the standard value), then Save. It works straight away, even in a running game; weight changes need a fresh vehicle.

It's also in the in-game menu (F7, Handling) for the vehicle you're in: left and right to change, Enter for the standard value. That saves by itself.

To use someone else's: **Upload file** (a handling.cfg, or a .txt with handling lines in it), drop it on the window, or paste the line. Handling that comes in a vehicle mod's folder or archive is used too. Yours is saved in `<game>/sa-coop/handling/` and shared through the server; where both players have changed the same vehicle, each keeps their own. The game's own handling.cfg is never changed.

## Other mods

The **Mods** tab takes any mod that replaces the game's files: weapons, people, textures, HUD, animations, sounds, game data. Drop in the archive, folder or files, however they're laid out. They live in `<game>/sa-coop/mods/`, one folder each; where two change the same file, the higher one wins. Changes show the next time the game starts from the launcher. The game's own files aren't touched, and these mods aren't shared through the server.

`.asi` plugins run only if you tick them: they're programs, and some won't get on with co-op. Not supported: CLEO scripts, new CJ clothes, mods that add things rather than replace them (new maps), and changes to `gta.dat`.

## Frame rate

The launcher limits the game to 60 frames a second. Its physics goes wrong above that: cars skid as if their brakes were on. You can turn this off in Settings.

## Sharing mods through the server

When you join a server, the launcher sends it your custom vehicles and skins and fetches everyone else's before the game starts. They're kept in `<game>/sa-coop/shared/`. If someone shares a new one while you're playing, a chat message says so; restart the game to see it.

- The server's port must be open for **TCP** as well as UDP (7777).
- Two mods for the same vehicle: you see your own.
- Don't want one? Untick it on the Vehicles tab. Sharing as a whole is a tick box in Settings, and in Host for the server.

## Custom skins

Download character models yourself (a `.dff` plus a `.txd` with the same name, e.g. `goku.dff` and `goku.txd`). Put them in `<game folder>/sa-coop/skins/`.
1. In the launcher, go to **Character → Custom skins → Install skins into the game**. This packs them into `sa-coop/skins.img` and adds one line to `data/gta.dat`. A backup is saved as `gta.dat.sa-coop-backup`.
2. Restart the game.
3. Pick the skin in the launcher's Character tab, or in game under **F7 → Player → Custom skins**.

Other players get your skins from the server. Skins load into the game's special-character slots 6–10, so a story mission that uses those slots can briefly swap a skin.

## In-game mod menu (F7)

Press **F7** in game. The menu shows in the help box at the top left; your character's controls are frozen while it's open.
- **Arrow Up/Down** move, **Enter / Right** select, **Backspace / Left** go back, **F7** close.
- **Player:** heal, full armour, +$10,000, god mode, change skin (any base-game ped, or CJ).
- **Clothes (CJ):** every shop item from `shopping.dat`, grouped by body part, plus "Reset to default". Other players see the change.
- **Weapons:** melee, pistols, shotguns, SMGs, rifles, heavy, thrown and other, plus "Remove all weapons".
- **Vehicles:** cars, sports, bikes, vans and trucks, emergency, aircraft, boats, fun. A vehicle spawns in front of you **for everyone**, through the server. Also "Repair my vehicle" and "Flip my vehicle".
- **How vehicles spawn** (bottom of the Vehicles page, and on the garage page): "Spawn inside it" puts you at the wheel at once instead of having it in front of you, and "Replace the last one" takes away the vehicle you spawned before, unless another player is in it. Both are remembered.
- **Tune my vehicle** (while you're in one): a full mod shop that everyone sees, including players who join later.
  - Body parts: spoilers, hoods, vents, roofs, side skirts, exhausts, front and rear bumpers, bullbars and lights. Only the parts that fit your car are listed, using the game's `carmods.dat`. Wheel Arch Angels (Alien / X-Flow) and Loco Low Co. parts are included.
  - Nitro (2x, 5x, 10x). Fire it with the vehicle fire button.
  - Wheels: all 17 rims.
  - Stereo (bass boost) and hydraulics.
  - Paint: primary and secondary colour from all 127 game colours, random colours, and paint jobs on cars that have them.
  - Performance: engine stage 1-3 (more acceleration and top speed), brakes stage 1-3, bulletproof tyres, and armour (bullet, fire and explosion proof).
  - "Repair & clean" and "Reset all tuning".
  Installed parts show as `[x]`; selecting one again removes it. Body parts and wheels only fit normal cars; colours and performance work on any vehicle.
- **Spawn people:** bodyguards who follow you and carry an AK, gang members, and civilians. Other players see them too, including where they move, their weapon and their shooting. Damage to them is decided on the owner's game.
- **Wheel colour:** Tuning → Paint & colours → Wheel colour tints the rims of the car you're in (any of the 128 game colours, or stock). It's synced and saved in the garage. The game has no wheel colours of its own, so the mod tints each car's wheels only while that car is drawn.
- **Garage:** "Save this vehicle" stores the car you're in with its paint, parts and performance upgrades in `sa-coop/garage.json`. Each saved car can be spawned (for everyone, fully tuned) or deleted.
- **World:** time and weather. These are local only.
