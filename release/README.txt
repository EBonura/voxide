VoXide (PSX)  -  v0.4.4
======================

In v0.4.4, moving the highlight and pressing Cross together only moves the
highlight. Press Cross again to confirm. Leaving the format warning cancels
the request. Invert Look Y and Tutorial now toggle once per press.

A Minecraft-style survival sandbox for the PlayStation 1, written in Rust.
This is an early playable build: world generation, mining, crafting and
survival work, but much of the game is still unfinished.
In v0.4.3, world saves and settings share a memory card reader. A full card
reports the problem without a redundant write attempt. Keep three free blocks
for the largest replacement world so the old copy survives until the new save
is written.

Version 0.4.2 added torch lighting, doors, beds, levers, pistons and ladders.


New in v0.4.1: a LOAD WORLD row on the title screen that brings back the world on
the memory card (dim, with the reason, when there is no card or no saved world);
TNT chains that finish in under half the time; a 20 block view distance (it was 16); music (four piano pieces, 10 to
20 minutes apart as in Java, with a MUSIC VOLUME setting); a player page with
armour you wear a piece at a time, an off hand, a choice of weapon and a 2x2
crafting grid; TNT and fire with Java-inspired ignition, fuses and blasts; a
CONTROLS card in the menus; a nested pause menu and settings (video, sound,
sticks, gameplay); the same buttons in every inventory screen; BRIGHTNESS and
SCREEN X / SCREEN Y settings; and mobs that hit once a second, as in Java.
Settings now reach the memory card only when you choose SAVE SETTINGS. Saves
from this version do not load in 0.3.2; older saves load in 0.4.1.

New in v0.3.2: portals drawn as Java's blended sheets, and the Void portal
walks through like the Nether one; dying in the Inferno or the Void respawns
you in the overworld; holding L2 keeps placing blocks and holding Cross keeps
hopping; saving to a memory card with no directory asks before formatting it;
and a faster world, so a flowing lake or lava stream no longer drags the frame
rate down.

New in v0.3.1: thunderstorms like Minecraft Java Edition's, with lightning,
thunder and dark storm clouds; rain, snow or nothing depending on the biome,
and a rain sound; saves that keep the weather, never freeze the screen and keep
the previous save if the card is pulled mid-save; and a CHEATS page in the
options menu (time, weather, lightning, flight and more).

New in v0.3.0: closer still to Minecraft Java Edition. Java's day and night
(sky light, the sun's arc and size, sunsets, thunderstorms), Java's hunger,
attack cooldown and tool durability; only the pause menu pauses; mobs that
see you, keep their distance, shoot from range, and tamed wolves that follow
and fight; blocks held as 3D models; saves that keep the world's seed; and
a round of fixes (ladder fall damage, farms, the furnace and crafting
buttons, a load item duplication).

New in v0.2.1: the right stick turns 30% faster, and a mob under the
crosshair is targeted before the block behind it.

New in v0.2.0: movement, mining, combat, hunger, mob spawning, day length,
fluids and more follow Minecraft Java Edition's numbers; the inventory is an
icon grid; chests and furnaces move whole stacks; saves keep chests, furnaces,
enchantments, the current dimension and return portals.

To run:
  - Boot voxide.cue in a PS1 emulator (PSoXide, DuckStation, or PCSX-Redux), or
  - burn it to a CD-R and run on a modchipped console.

Music: Mulula VGM Loops, Simple Piano Music Vol 1 (Aranha, Melodia, Nulo,
Pianeta, Side Label, Talher), CC BY 4.0, https://mululavgmloops.itch.io/
Arranged into longer pieces and converted to XA-ADPCM for this game.

Bonnie Studios  -  https://bonnie-studios.itch.io
