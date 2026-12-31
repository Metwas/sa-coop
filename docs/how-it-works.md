# How SA Co-op works

[← Back to the README](../README.md)

## Pieces

| Piece | What it does |
|---|---|
| `sa-coop` | The launcher. It can also host a server itself |
| `sa-coop-server` | A server without a window |
| `sa_coop_client.dll` | Runs inside the game: sync, seats, missions and the mod menu |
| `sa-coop-injector.exe` | Starts `gta_sa.exe`, loads the DLL, then lets the game run. On Linux it runs through Proton |

The mod only works with **`gta_sa.exe` 1.0 US** (14,383,616 bytes). Steam's current version lays out its memory differently, which is why `install.sh` downgrades it. The patch archive's SHA-256 is pinned, and every output file is checked before anything is replaced.

## Keeping the games in step

- **Movement:** every update carries the sender's clock time. Other players are shown about 110 ms in the past, blending between real updates. If updates stop, they keep moving for at most 250 ms.
- **Animations:** other players are real game characters doing the game's own tasks, so walking, climbing in and being dragged out look as they do in the normal game. Jumps, falls, climbs and deaths are sent as actions.
- **Seats:** the server decides who sits where. A tap on **F** gives you the driver's seat if it's free, otherwise the first free passenger seat. Holding it for about half a second hijacks the driver. The others only see a hijack once the driver is really being pulled out, so you can still walk away from it. As a passenger, a tap gets you out (at speed, you jump), holding it takes the wheel, and **J** moves you to the next free seat.
- **Cars:** each player car has one owner, whose game simulates it. That's the driver or, for an empty car, the nearest player within 150 m. It changes hands only when someone else is at least 8 m closer. The others steer their copy towards the owner's, so suspension and collisions stay physical.
- **Hits are decided by the shooter:** if your bullet, swing, rocket or car hits another player in your game, it's a hit, and their game applies the damage.
- **Explosives:** rockets, grenades, molotovs and tear gas are launched in every game at once.
- **Traffic and pedestrians:** the server drives traffic along the game's own road data, so everyone sees the same cars. They stop for cars and players in the way.
- **Wanted level:** when a nearby player's level goes up, yours rises to match. Each game sends its own police.
- **Time and weather** follow the player who joined first. The mod menu's **World** page changes them for everyone.
- **Far-away players** (300 m) only show on the map.
- **Repair:** every 5 seconds the server sends who sits where and which cars exist, so the games can fix any differences.

## Story missions

Only the host's game runs the mission script. Two copies would drift apart, since scripts depend on random numbers and timing. The host sends what's happening (markers, texts, cutscenes, mission people and cars), and the other games show it.

The first player to join is the host, and gets the role back after a lost connection. Lines that mention `story` in `sa-coop/client.log` show what the link is doing.

## Mods

Everything lives in `<game>/sa-coop/`.

| Folder | Contents |
|---|---|
| `vehicles/` | Custom vehicles, packed into `vehicles.img` |
| `skins/` | Custom characters, packed into `skins.img` |
| `sounds/<vehicle>/` | Engine sounds for vehicles that aren't modded |
| `handling/` | Your handling changes |
| `mods/` | Other mods, one folder each. If two change the same file, the higher one in the list wins |
| `shared/` | What other players' games sent you |

The game's own files stay as they were, with one exception: installing skins adds a line to `data/gta.dat`, after saving a copy as `gta.dat.sa-coop-backup`.

### Vehicles

A vehicle mod replaces the look of one of the game's vehicles. Its tuning parts and colours stay those of the vehicle it replaces. Models that would crash the game, such as ones without collision data or with missing wheels, are refused.

### Wheels

Besides the game's own, there are 36 wheels made for this mod: mud terrain, beadlock, all-terrain and several road styles for cars and quads, and separate ones for motorbikes and bicycles. **Wheel size** and **width** work on any of them, and **stance** on everything but bikes.

### Engine sounds

Name the files `idle`, `rev`, `accel`, `cruise` or `decel`; `sanchez_idle.wav` works too. Anything missing stays standard, and one file called `engine` does for all but `decel`. Packs laid out by bank number (`Bank_041/sound_001.wav`) are understood. Keep sounds to a few seconds, because the game has little room for them.

### Handling

Start from a preset or move the sliders. Changes work straight away, even in a running game, except weight, which needs a fresh vehicle. The game's `handling.cfg` is never changed.

### Sharing

When you join a server, the launcher sends it your custom vehicles, skins, sounds and handling, and fetches everyone else's before the game starts. This uses TCP on the server's port.

- If you both change the same vehicle, each of you sees your own.
- If someone shares something new while you're playing, a chat message says so. Restart the game to see it.
- Sharing can be turned off in **Settings**, or for the whole server in **Host**.

## Master servers

A server started without `--free-roam` is a master: other servers can register with it on UDP 7790, using `--register-with HOST`, and the launcher can ask it for the list.

## Co-op side missions

These are extra missions of your own, separate from the story. They're off by default: start a master server with `--missions`. They're read from `missions.json` in the server's data folder, which is written on first run. Walk into a mission's marker to start it for everyone.

| Step | Done when |
|---|---|
| `Reach` | One player, or all of them, get to a place |
| `AllInVehicle` | Everyone is in a vehicle |
| `AllInSameVehicle` | Everyone is in the same vehicle |
| `Survive` | The time is up |
| `EnterVehicle` | One player, or all of them, are in a mission vehicle |
| `DeliverVehicle` | A mission vehicle gets to a place |

Mission vehicles are listed by key, and losing one fails the mission. This is part of the built-in "Grove Street Delivery":

```json
"vehicles": [{ "key": "greenwood", "model": 492, "pos": [2505.0, -1680.0, 13.3], "heading": 90.0, "colors": [59, 59] }],
"steps": [
  { "text": "Get in the Greenwood.", "goal": { "type": "EnterVehicle", "vehicle": "greenwood", "all": true } },
  { "text": "Deliver it to Unity Station.", "goal": { "type": "DeliverVehicle", "vehicle": "greenwood", "pos": [1760, -1900, 13.5], "radius": 15 } }
]
```
