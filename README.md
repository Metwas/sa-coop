<p align="center">
  <img src="docs/banner.jpg" alt="SA Co-op: Coop &amp; Stuff">
</p>

<p align="center">
  <a href="https://github.com/Metwas/sa-coop/releases/latest"><img src="https://img.shields.io/github/v/release/Metwas/sa-coop?color=fc8c38&label=release" alt="Latest release"></a>
  <a href="https://github.com/Metwas/sa-coop/actions/workflows/release.yml"><img src="https://github.com/Metwas/sa-coop/actions/workflows/release.yml/badge.svg" alt="Release build status"></a>
  <img src="https://img.shields.io/badge/game-GTA%20San%20Andreas%201.0%20US-555" alt="For GTA San Andreas 1.0 US">
  <img src="https://img.shields.io/badge/platform-Linux%20(Proton)-555" alt="Platform: Linux, through Proton">
  <img src="https://img.shields.io/badge/built%20with-Rust-555" alt="Built with Rust">
</p>

SA Co-op is a multiplayer mod for **GTA San Andreas**. Drive, fight and play the story missions together, each on your own PC, with one app to set everything up. It's made for two players, and more can join.

**[Install](#install)** · **[Play](#play-together)** · **[Story missions](#story-missions)** · **[Mod menu](#mod-menu)** · **[Launcher](#launcher)** · **[Controls](#controls)** · **[Known limits](#known-limits)** · **[Development](#development)**

## Features

- **Story missions together.** Cutscenes, dialogue, markers, mission people and cars show on every screen.
- **Ride with each other.** Get in as a passenger, swap seats on the move, jump out, or hijack the driver.
- **One shared city.** Everyone sees the same traffic, pedestrians, time and weather.
- **Shared mod shops.** Your passenger watches the paint and parts go on.
- **Real fights.** Weapons, rockets, explosions, car damage and wanted levels all carry over.
- **Any look.** Play as CJ with clothes from the shops, any character in the game, or a skin you downloaded.
- **Mods without the mess.** Drop in vehicles, skins, sounds and other mods. Your game's own files are kept, and friends get your vehicles and skins from the server.
- **A mod menu on F7.** Vehicles, tuning, weapons, bodyguards and super powers.

## Install

You need Linux, the Steam version of GTA San Andreas, and Proton.

```sh
git clone https://github.com/Metwas/sa-coop.git
cd sa-coop
./install.sh
```

The script asks for your password to install the build tools. It then finds your game, downgrades it to version 1.0 US (about 840 MB to download), builds the mod, installs it and adds **SA Co-op** to your app menu.

- **Your original files are kept** in the game's `backups` folder. *Verify integrity of game files* in Steam puts everything back.
- **Old saves don't work.** Saves made with the Steam version crash 1.0, so start a new game.
- **Everyone needs the same version of the mod.** It's shown at the bottom right of the launcher.

| Option | What it does |
|---|---|
| `--game DIR` | Use a game folder the script didn't find |
| `--skip-deps` | Don't install build tools |
| `--skip-downgrade` | Leave the game's version alone |

### Updates

The launcher looks for a new release on GitHub when it starts and every six hours, or when you click **Settings → Check for updates**. Nothing is downloaded until you click **Update**. The files are checked against the release's checksums and replaced together, then **Restart** opens the new version. Do this on every PC you play on, and stop your server first if you're hosting.

If you changed the code yourself, update with `git pull` and `./install.sh` instead.

## Play together

1. Open **SA Co-op** and choose who you are on the **Character** tab.
2. One player clicks **Start server**, then **Join**.
3. The others find the server on the **Servers** tab and click **Connect**. If it isn't listed, type its address and click **Add**.
4. Start a new game or load a save. You're connected once you're in the world.

To play over the internet, the host opens port **7777** for both UDP and TCP.

## Story missions

<p align="center">
  <img src="docs/missions.jpg" alt="Top: the host waits at a mission marker while the partner is told to come over. Bottom: both watch the same cutscene">
</p>

One player's game runs the story: the first to join, called the **host**. The others play along.

- **Starting:** the mission begins when everyone is at the marker. The host can press **Y** to start at once, which brings the others over.
- **During:** everyone sees the cutscenes, dialogue, markers, and the mission's people and cars. When the mission moves the host somewhere else, the others come along.
- **Ending:** it passes or fails for everyone, and everyone gets the money.
- **Side activities**, such as taxi jobs, races and gyms, stay each player's own.

### Mod shops

<p align="center">
  <img src="docs/mod-shop.jpg" alt="A lowrider getting a red and yellow paint job, seen by the driver and the passenger">
</p>

When someone drives into a mod shop, anyone riding along, on the mission with them or standing near the door sees it too. If you're on foot, press **Y** to stop watching. Garage doors open and close together as well.

## Mod menu

| Tune the car you're in | Fly, glow and blast things |
|---|---|
| <img src="docs/menu.jpg" alt="The mod menu open on Tune my vehicle, next to a green Savanna"> | <img src="docs/powers.jpg" alt="Another player flying above a palm tree with a golden aura"> |

Press **F7** in the game. Move with the arrow keys, choose with **Enter** and go back with **Backspace**.

| Page | What's there |
|---|---|
| **Player** | Health, armour, money, god mode and changing character |
| **Super powers** | Turns on flying, energy blasts, super speed and super jumps |
| **Clothes** | Everything the shops sell, for CJ |
| **Weapons** | Every weapon |
| **Vehicles** | Over 150 vehicles, which appear for everyone. You can choose to start **inside** one instead of having it in front of you, and to **replace** the last one |
| **Tune my vehicle** | Parts, wheels, nitro, hydraulics, paint and performance |
| **Handling** | How the car you're in drives |
| **Garage** | Save the car you're in and bring it back later |
| **Saved sets & outfits** | Weapon sets and outfits you saved |
| **Spawn people** | Bodyguards, gang members and passers-by |
| **World** | Time and weather, for everyone |

## Launcher

<p align="center">
  <img src="docs/launcher.jpg" alt="The launcher's Character tab with CJ in 3D, and its Vehicles tab with a tuned Elegy">
</p>

**Character** and **Vehicles** show a 3D preview: drag to turn, scroll to zoom. Set up a car's paint, parts, wheels and handling, click **Save to garage**, and it's waiting under **F7 → Garage** in the game.

### Adding mods

| Mod | Where it goes | Friends get it from the server |
|---|---|---|
| **Vehicles** (`.zip`, `.7z`, `.rar` or `.dff` + `.txd`) | Drop it on the **Vehicles** tab | Yes |
| **Engine sounds** (`.wav` named `idle`, `rev`, `accel`, `cruise` or `decel`) | Drop them on the **Vehicles** tab, with the vehicle showing | Yes |
| **Handling** (`handling.cfg` or a line from one) | **Vehicles → Handling → Upload file** | Yes |
| **Character skins** (`.dff` + `.txd` with the same name) | Put them in `<game>/sa-coop/skins/`, then **Character → Custom skins → Install skins into the game** | Yes |
| **Everything else that replaces game files**: weapons, textures, HUD, animations | Drop it on the **Mods** tab | No |

New mods show the next time you start the game from the launcher. A custom vehicle takes the place of one of the game's own, and unticking it brings the normal one back.

`.asi` plugins only run if you tick them, because they're programs: only use ones you trust. CLEO scripts, new CJ clothes and new maps aren't supported.

[More about vehicles, wheels, sounds and handling →](docs/how-it-works.md#mods)

## Controls

| Key | Action |
|---|---|
| `F` | Get into the nearest vehicle, in the driver's seat if it's free. Also gets you out, or makes you jump if it's moving |
| Hold `F` | Hijack the driver, also from the passenger seat |
| `J` | In a car: move to the next free seat |
| `T` | Chat. `Enter` sends, `Esc` cancels |
| `F5` | Save to slot 8, on foot and outside missions |
| `F7` | Mod menu |
| `Y` | Start the mission without waiting, or stop watching a mod shop |

With super powers on, while on foot:

| Key | Action |
|---|---|
| `1` | Fly or land. `W` `A` `S` `D` steers, `Space` goes up, `Shift` goes down |
| `2` | Energy blast |
| `3` (hold) | Charge up for a bigger blast, or to fly faster |
| `4` | Dash forward |

## Known limits

- **Only the host can complete mission objectives**, and only the host's save moves on in the story.
- Mission timers, counters and pickups don't show for the others.
- If the host skips a cutscene, it's skipped for everyone.
- Dents can look different on each screen. The car's health is shared.
- The game is held to 60 frames a second, because its physics goes wrong above that. You can turn this off in **Settings**.
- It has been played with two players. The server allows 16, but larger groups are untested.

## Troubleshooting

- **The game won't start, or crashes:** open **Status & logs** in the launcher. The game's own log is `sa-coop/client.log` in the game folder.
- **It crashes when loading a save:** the save is probably from the Steam version. Start a new game.
- **You can't connect:** check that both launchers show the same version, and that port 7777 is open for UDP and TCP.
- **Something's wrong after adding a mod:** untick it in the launcher and start the game again.

## Dedicated server

```sh
./dist/sa-coop-server --name "Grove Street" --port 7777 \
    --game-dir "$HOME/.steam/steam/steamapps/common/Grand Theft Auto San Andreas"
```

It needs the game's files for the roads that traffic drives on. Run it with `--help` to see every option. It can also list other servers and run [co-op side missions you write yourself](docs/how-it-works.md#co-op-side-missions).

## Development

```sh
./build.sh       # build everything into dist/
./dist/sa-coop   # open the launcher
cargo test --release -p protocol -p gamedata -p server -p launcher
```

| Folder | Contents |
|---|---|
| `crates/launcher` | The app: characters, vehicles, mods, servers and starting the game |
| `crates/server` | Server: seats, traffic, pedestrians and who runs the story |
| `crates/client-hook` | The part that runs inside the game |
| `crates/injector` | Starts the game with the mod loaded |
| `crates/protocol` | Network messages and smooth movement |
| `crates/gamedata` | Reads the game's models, vehicles, clothes and roads |

[How it works](docs/how-it-works.md) explains how the games are kept in step.

## Credits

Linked story missions follow the approach of [Karimov-Akbar/sa-coop](https://github.com/Karimov-Akbar/sa-coop) (MIT).

---

SA Co-op is a fan project and isn't affiliated with or endorsed by Rockstar Games or Take-Two Interactive. You need your own copy of the game. The screenshots show the real mod, with two games playing together on a test server.
