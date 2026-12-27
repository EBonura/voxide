# Shaped-block culling and draw order (2026-12-25)

## Symptom

In a build with 817 shaped blocks (411 stairs, 192 slabs, 177 fences, 16 doors,
13 torches, 8 beds), stairs, doors and beds flickered or went missing, and the
frame rate sat around 10-13 fps.

## Cause

Shapes share the `MAX_PLANT_QUADS` (256) per-frame pool with cross plants, dust
and drops. Shapes behind the camera, off screen or in other rooms were
processed like visible ones, in chunk order, so the pool could run out before
the nearby ones.

## Changes (`game/src/main.rs`)

- `render_plants`: shaped blocks and wire now pass `cell_in_view` (the cross
  plants' sphere-vs-frustum test) before any face is projected.
- `render_plants`: two passes over `world::for_plants`. Pass 0 draws shapes
  within `NEAR_SHAPE` (6 blocks, each axis); pass 1 draws everything else.
- `push_world_quad`: quads wholly off one screen edge (`off_screen`) no longer
  take a packet.
- The pool size is unchanged: the maintainer does not want the budget raised.
- `pgo/voxide.layout` regenerated with `make pgo-order`.

## Measured

Headless PSoXide, replaying a card demo recorded in that build, first 1,244
demo frames:

| | before | after |
| --- | --- | --- |
| average fps | 9.8 | 15.6 |
| slowest 100 frames | 8.5 | 12.4 |
| fastest 100 frames | 11.7 | 18.9 |

An intermediate version with only the off-screen test and near-first order was
**slower** (about 8 fps): off-screen rejects did not fill the pool, so far more
faces got projected. Keep the whole-cell test.

## Still open

- Distant shapes can still drop when the pool is full (seen: one far torch
  drawn before, missing after).
- Nothing tests whether a shape is hidden behind walls or floors.
- Not tested on DuckStation or real hardware; PC port not touched.
- CHANGELOG entry added for the next release.
