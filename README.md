# VIper Discord Presence

Shows what you're doing in GTA VI as your Discord Rich Presence. It updates by itself while you play: on foot, driving or flying a named vehicle, in a cutscene or in the menus, with your wanted level, speed and the area you're in. Everything is editable from the mod's settings page in the VIper launcher.

## Features

- **Live scenes**: On foot, In a vehicle, Flying, Cutscene and Menus / loading, each with its own two lines of text.
- **Activity**: Standing, Walking, Running, Sprinting, Swimming, Falling, Driving or Flying.
- **Named vehicle**: the name the game shows for the vehicle you're in.
- **Wanted level**: shown as ★1 to ★6, and hidden when you have none.
- **Where you are**: the nearest of Leonida's landmarks (within 350 m), otherwise its region, plus raw coordinates. You can add your own named areas.
- **Speed**: m/s on foot, knots in the air, mph in vehicles, or pick a unit yourself.
- **In-game clock** and elapsed time.
- **Pictures, hover text and a party count** (for example "1 of 2").
- **Join and Spectate buttons**. These are built in and can't be changed from the settings page or the toml files.
- **Settings page** in the VIper launcher. Changes are picked up within seconds, with no restart.
- **Automatic bridge**: the helper program that talks to Discord is inside the mod. It starts with the game and closes when the game does.

## Install

1. Create a Discord application at <https://discord.com/developers/applications> (**New Application**). Its **name** is what Discord shows after "Playing". Copy its **Application ID**.
2. Optional: under **Rich Presence → Art Assets**, upload your pictures and note their names.
3. Put `viper_discord_presence.dll` and `viper_discord_presence.ui.html` in your game's `mods` folder.
4. Open the mod's settings page in the VIper launcher and paste your Application ID. **Nothing is shown in Discord until you do.**
5. Make sure Discord is running, then start the game.

## Using it

### Settings page

| Section | What it does |
|---|---|
| Discord | Application ID, how long until the status clears, when to show the menu text, how often the game reports its state, and switches to start the bridge or show its window |
| What each moment says | Two lines of text for each scene, built from the words below |
| Pictures | Image names, plus the hover text for each |
| Party | Party ID, players now and players max |

Click a word under the text boxes to add it to the line you're editing. Empty lines are hidden. Discord needs at least 2 characters in a line. A preview shows roughly what Discord will display.

### Words you can use in text

| Word | Shows |
|---|---|
| `{activity}` | Standing, Walking, Running, Sprinting, Swimming, Falling, Driving or Flying |
| `{vehicle}` | The vehicle's name, empty on foot |
| `{wanted_text}` | ★1 to ★6, empty with no wanted level |
| `{wanted}` | The wanted level as a number, 0 to 6 |
| `{clock}` | The game clock (`HH:MM`) |
| `{speed}` | m/s on foot, knots while flying, mph otherwise |
| `{mph}` `{ms}` `{kmh}` `{knots}` | Speed in that one unit, whatever the scene |
| `{area}` | The nearby landmark or region |
| `{coords}` | x, y, z in metres (`{x}` `{y}` `{z}` give one number each) |

Default text for the second line while on foot, driving or flying is `{speed} {wanted_text} → {area}`, for example `42 mph ★2 → Vice City Downtown`. Empty parts are dropped, along with any dangling arrow.

### Menus

The game doesn't say when you're in a menu or paused, so the mod guesses. The menu text shows when you haven't moved or turned for 20 seconds (the **idle** setting), or when the game stops updating its state file for 10 seconds. Standing still in the game for that long therefore also shows the menu text. Set idle to 0 to turn that rule off.

### Your own areas

Add named places in `discord-presence.toml` (in `mods\viper-discord-presence\`), after the `[scene.*]` sections:

```toml
[[area]]            # a box: two opposite corners
name = "My Base"
x1 = 100
y1 = -50
x2 = 0
y2 = 50

[[area]]            # or a circle: a centre (x1, y1) and a radius r
name = "Lighthouse"
x1 = 250
y1 = -300
r = 40
```

Turn on `{coords}` to find the numbers. The first area that contains you wins. Yours are checked before the built-in places. To drop the built-in Leonida places, add `no_builtin_areas = true` near the top of the file, above the `[scene.*]` sections.

## Files

| File | Where | Purpose |
|---|---|---|
| `viper_discord_presence.dll` | `mods\` | The mod |
| `viper_discord_presence.ui.html` | `mods\` | The settings page |
| `viper_discord_presence.toml` | `mods\` | Settings saved by the page |
| `discord-presence.toml` | `mods\viper-discord-presence\` | Starting settings and your own areas, written once and never replaced |
| `viper-discord-bridge.exe` | `mods\viper-discord-presence\` | The helper, written by the mod |
| `bridge.log` | `mods\viper-discord-presence\` | What the helper is doing |

Settings saved on the page override `discord-presence.toml`.

## Troubleshooting

- **Nothing in Discord**: check the Application ID, and that Discord is running on the same PC. Look at `bridge.log`; it says which settings file it uses, whether it connected, and every presence it sets.
- **A setting doesn't take**: the page's saved value wins over `discord-presence.toml`. `bridge.log` shows which file is in use.
- **Updating**: end `viper-discord-bridge.exe` in Task Manager first, so the new copy can be written.
- **Want to see the helper**: turn on "show the bridge window" on the settings page.

## Notes and limits

- Activity, speed, flying and menu detection are guesses from position, speed and water height, because the game doesn't expose them directly. Treat them as approximate.
- Flying means a vehicle more than 8 m above the ground or water. A helicopter or plane sitting on the ground counts as a vehicle.
- The game state is sampled every few seconds, so brief moments (a short sprint, a car jump) can be missed.

## Building from source

The mod (`discord-presence`) and the bridge (`discord-presence-bridge`) are built separately. Build the bridge **outside any mod folder** (for example on the Desktop) with `cargo build --release`, copy `viper-discord-bridge.exe` into `discord-presence\bridge\`, then build the mod in your VIper source tree under `mods\examples\` for the `x86_64-pc-windows-msvc` target. See `README.txt` for the full steps.
