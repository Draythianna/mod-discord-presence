# Changelog

## v0.1.1

- Added an **Activity** word: Standing, Walking, Running, Sprinting, Swimming, Falling, Driving and Flying.
- Added **position**: `{coords}` (and `{x}` `{y}` `{z}`) and `{area}`, with named places across Leonida and support for your own areas.
- Added a **Flying** scene for vehicles that fly, with its own text and settings boxes.
- Added **speed**: `{speed}` (m/s on foot, knots in the air, mph otherwise) and `{mph}`, `{ms}`, `{kmh}` and `{knots}` for a fixed unit.
- The wanted level now shows as **★1 to ★6** (`{wanted_text}`), and is hidden at no wanted level.
- **Menus** now show after you stand still for a set time, as well as when the game stops updating.
- The helper program now **closes by itself** when the game closes.
- The **Join and Spectate buttons are locked** and only allow Discord links.
- Updated defaults, including `{speed} {wanted_text} → {area}` for the second line on foot, in a vehicle and flying.
- The helper writes `bridge.log` to help find problems.
- Fixed the helper crashing when it was started from the mod.

## v0.1.0.1

- Fixed the menus scene not showing while browsing menus.

## v0.1.0

- First release.
- Shows whether you're on foot, driving a named vehicle, in a cutscene or in the menus, along with your wanted level.
- Images, a party count and Join and Spectate buttons.
- A settings page in the VIper launcher.
