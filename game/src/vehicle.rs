//! Boats and minecarts: a small fixed pool of rideable entities for the PS1
//! build. Boats float on water and are driven by WASD when ridden; minecarts
//! sit on RAIL blocks and roll along connected rails. Both drop their item when
//! broken and are saved in the VOXS v25 tail section.

use crate::*;
use crate::bstate;

const MAX_VEH: usize = 6;
pub const KIND_BOAT: u8 = 0;
pub const KIND_CART: u8 = 1;
const REC_BYTES: usize = 16;

static mut USED: [bool; MAX_VEH] = [false; MAX_VEH];
static mut KIND: [u8; MAX_VEH] = [0; MAX_VEH];
static mut DIM: [u8; MAX_VEH] = [0; MAX_VEH];
static mut X: [i32; MAX_VEH] = [0; MAX_VEH];
static mut Y: [i32; MAX_VEH] = [0; MAX_VEH];
static mut Z: [i32; MAX_VEH] = [0; MAX_VEH];
static mut YAW: [u16; MAX_VEH] = [0; MAX_VEH];
static mut VX: [i32; MAX_VEH] = [0; MAX_VEH];
static mut VZ: [i32; MAX_VEH] = [0; MAX_VEH];
static mut RIDING: i8 = -1;
static mut WAKE_T: u16 = 0;
static mut TURN_TARGET: [u16; MAX_VEH] = [0; MAX_VEH];
static mut TURNING: [bool; MAX_VEH] = [false; MAX_VEH];

/// Boat top speed: 1.5x the player's sprinting speed (8.424 blocks/s).
const BOAT_MAX_Q8: i32 = crate::WALK_Q8 * crate::SPRINT_PCT * 3 / 200;
/// High enough to reach BOAT_MAX_Q8 against BOAT_DRAG (drag-only steady speed
/// is about 3500 Q8, comfortably above the 2298 Q8 cap).
const BOAT_ACCEL_Q8: i32 = units::cbps2_q8(3600);
const BOAT_DRAG: i32 = 244;
/// Minecart top speed: 2x the player's sprinting speed (11.224 blocks/s).
const CART_MAX_Q8: i32 = crate::WALK_Q8 * crate::SPRINT_PCT * 2 / 100;
/// High enough to reach CART_MAX_Q8 against CART_DRAG (drag-only steady speed
/// is far above the 3068 Q8 cap).
const CART_ACCEL_Q8: i32 = units::cbps2_q8(3600);
/// Rolling friction: 252/256 per tick keeps coasting momentum for several
/// seconds (244 bled it out in about a third of a second).
const CART_DRAG: i32 = 252;
/// Below this speed an unpowered cart settles to rest instead of creeping.
const CART_STOP_Q8: i32 = 32;
/// Slope gravity along the track (1800 hundredths of a block/s^2 ~= 82 Q8/tick/tick).
const CART_GRAV_Q8: i32 = units::cbps2_q8(1800);
/// Downhill momentum may exceed the normal powered cap up to 1.5x.
const CART_GRAV_CAP_Q8: i32 = CART_MAX_Q8 * 3 / 2;

pub fn reset() {
    unsafe {
        USED = [false; MAX_VEH];
        RIDING = -1;
        TURNING = [false; MAX_VEH];
    }
}

pub fn reset_session() {
    reset();
}

pub fn count() -> usize {
    let mut n = 0;
    let mut i = 0;
    while i < MAX_VEH {
        if unsafe { USED[i] } {
            n += 1;
        }
        i += 1;
    }
    n
}

pub fn riding() -> i32 {
    unsafe { RIDING as i32 }
}

fn find_free() -> Option<usize> {
    let mut i = 0;
    while i < MAX_VEH {
        if !unsafe { USED[i] } {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn spawn(kind: u8, dim: u8, x: i32, y: i32, z: i32, yaw: u16) -> Option<usize> {
    let i = find_free()?;
    unsafe {
        USED[i] = true;
        KIND[i] = kind;
        DIM[i] = dim;
        X[i] = x;
        Y[i] = y;
        Z[i] = z;
        YAW[i] = yaw & 0x0FFF;
        VX[i] = 0;
        VZ[i] = 0;
    }
    Some(i)
}

/// Place a boat on the water block at (bx, by, bz).
#[optimize(size)]
pub fn spawn_boat_at(bx: i32, by: i32, bz: i32, yaw: u16) -> Option<usize> {
    if !is_water(get_block_i32(bx, by, bz)) {
        return None;
    }
    spawn(
        KIND_BOAT,
        world::dimension(),
        bx * BLOCK + BLOCK / 2,
        (by + 1) * BLOCK - 8,
        bz * BLOCK + BLOCK / 2,
        yaw,
    )
}

/// Place a minecart on the rail block at (bx, by, bz).
#[optimize(size)]
pub fn spawn_cart_at(bx: i32, by: i32, bz: i32, yaw: u16) -> Option<usize> {
    let b = get_block_i32(bx, by, bz);
    if !bstate::is_rail(b) {
        return None;
    }
    let wx = bx * BLOCK + BLOCK / 2;
    let wz = bz * BLOCK + BLOCK / 2;
    spawn(
        KIND_CART,
        world::dimension(),
        wx,
        rail_surface_y(b, bx, by, bz, wx, wz),
        wz,
        yaw,
    )
}

fn cell_of(i: usize) -> (i32, i32, i32) {
    unsafe {
        (
            world_to_block_x(X[i]),
            world_to_block_y(Y[i]),
            world_to_block_z(Z[i]),
        )
    }
}

pub fn at_cell(dim: u8, bx: i32, by: i32, bz: i32) -> Option<usize> {
    let mut i = 0;
    while i < MAX_VEH {
        if unsafe { USED[i] && DIM[i] == dim } {
            let (vx, vy, vz) = cell_of(i);
            if vx == bx && vy == by && vz == bz {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Approximate ray pick against the vehicle boxes (Q12 direction, world units).
pub fn ray_pick(
    px: i32,
    py: i32,
    pz: i32,
    dx: i32,
    dy: i32,
    dz: i32,
    max_dist: i32,
) -> Option<usize> {
    let dim = world::dimension();
    let mut best: Option<(usize, i32)> = None;
    let mut i = 0;
    while i < MAX_VEH {
        if unsafe { USED[i] && DIM[i] == dim } {
            let cx = unsafe { X[i] };
            let cy = unsafe { Y[i] } + 10;
            let cz = unsafe { Z[i] };
            let rx = cx - px;
            let ry = cy - py;
            let rz = cz - pz;
            let t = (rx * dx + ry * dy + rz * dz) >> 12;
            if t > 0 && t <= max_dist {
                let qx = px + ((dx * t) >> 12);
                let qy = py + ((dy * t) >> 12);
                let qz = pz + ((dz * t) >> 12);
                let ex = cx - qx;
                let ey = cy - qy;
                let ez = cz - qz;
                let r = unsafe {
                    if KIND[i] == KIND_BOAT { 42 } else { 34 }
                };
                if ex * ex + ey * ey + ez * ez <= r * r {
                    if best.map_or(true, |(_, bt)| t < bt) {
                        best = Some((i, t));
                    }
                }
            }
        }
        i += 1;
    }
    best.map(|(i, _)| i)
}

/// Vehicle under the crosshair's hit or place cell.
pub fn near_pick(pick: &Pick, dim: u8) -> Option<usize> {
    if let Some(i) = at_cell(dim, pick.bx, pick.by, pick.bz) {
        return Some(i);
    }
    at_cell(dim, pick.px, pick.py, pick.pz)
}

pub fn mount(i: usize, player: &mut Player) {
    if i >= MAX_VEH || !unsafe { USED[i] } {
        return;
    }
    unsafe {
        RIDING = i as i8;
        player.x = X[i];
        player.y = if KIND[i] == KIND_BOAT {
            Y[i] + 14
        } else {
            Y[i] + 10
        };
        player.z = Z[i];
        player.vy = 0;
        player.on_ground = true;
        player.fall_peak = player.y;
    }
}

pub fn dismount(player: &mut Player) {
    unsafe {
        let i = RIDING;
        if i >= 0 {
            let i = i as usize;
            player.x = X[i];
            player.y = Y[i] + 18;
            player.z = Z[i];
            player.vy = 0;
            player.fall_peak = player.y;
        }
        RIDING = -1;
    }
}

/// Stop riding where you are: a death or a change of dimension.
pub fn leave() {
    unsafe { RIDING = -1 };
}

/// Break the vehicle in slot `i`; returns its item and drop position.
pub fn break_vehicle(i: usize) -> Option<(u8, i32, i32, i32)> {
    if i >= MAX_VEH || !unsafe { USED[i] } {
        return None;
    }
    unsafe {
        if RIDING == i as i8 {
            RIDING = -1;
        }
        let item = if KIND[i] == KIND_BOAT { BOAT } else { MINECART };
        let (x, y, z) = (X[i], Y[i] + 12, Z[i]);
        USED[i] = false;
        Some((item, x, y, z))
    }
}

fn axis_sign(v: i32) -> i32 {
    if v > 0 {
        1
    } else if v < 0 {
        -1
    } else {
        0
    }
}

fn clamp_speed(v: &mut i32, max: i32) {
    if *v > max {
        *v = max;
    } else if *v < -max {
        *v = -max;
    }
}

fn drag(v: &mut i32, f: i32) {
    *v = *v * f / 256;
}

/// Advance all vehicles one sim tick. `forward`/`strafe` are the rider's stick
/// axes (-127..127); `player` follows the ridden vehicle.
pub fn tick(player: &mut Player, forward: i32, strafe: i32) {
    let dim = world::dimension();
    let mut i = 0;
    while i < MAX_VEH {
        // A vehicle stands still while its chunk is not loaded: the empty chunk
        // reads as air, and a boat would sink through it.
        if unsafe {
            USED[i]
                && DIM[i] == dim
                && world::column_loaded(world_to_block_x(X[i]), world_to_block_z(Z[i]))
        } {
            let kind = unsafe { KIND[i] };
            if kind == KIND_BOAT {
                step_boat(i, player, forward, strafe, dim);
            } else {
                step_cart(i, player, forward, strafe, dim);
            }
        }
        i += 1;
    }
}

#[inline(never)]
#[optimize(size)]
fn step_boat(i: usize, player: &mut Player, forward: i32, strafe: i32, dim: u8) {
    unsafe {
        let bx = world_to_block_x(X[i]);
        let bz = world_to_block_z(Z[i]);
        let wy = world_to_block_y(Y[i] + 4);
        let water = is_water(get_block_i32(bx, wy, bz));
        if water {
            Y[i] = (wy + 1) * BLOCK - 8;
        } else if is_water(get_block_i32(bx, wy - 1, bz)) {
            Y[i] = wy * BLOCK - 8;
        } else {
            VX[i] = 0;
            VZ[i] = 0;
            if Y[i] > 4 && !aabb_collides_dims(X[i], Y[i] - 8, Z[i], 18, 16) {
                Y[i] -= 4;
            }
            if Y[i] < 0 {
                Y[i] = 0;
            }
            return;
        }
        let on_water = is_water(get_block_i32(bx, world_to_block_y(Y[i]), bz));
        let ridden = RIDING == i as i8;
        if ridden {
            YAW[i] = player.yaw;
        }
        drag(&mut VX[i], BOAT_DRAG);
        drag(&mut VZ[i], BOAT_DRAG);
        if ridden && on_water {
            let f = forward.clamp(-127, 127);
            let s = strafe.clamp(-127, 127);
            let (sy, cy) = (sincos::sin_q12(YAW[i]), sincos::cos_q12(YAW[i]));
            let fc = f * BOAT_ACCEL_Q8 / 127;
            let sc = s * BOAT_ACCEL_Q8 / 127;
            VX[i] += (sy * fc + cy * sc) >> 12;
            VZ[i] += (cy * fc - sy * sc) >> 12;
        }
        clamp_speed(&mut VX[i], BOAT_MAX_Q8);
        clamp_speed(&mut VZ[i], BOAT_MAX_Q8);
        let nx = X[i] + (VX[i] >> 8);
        let nz = Z[i] + (VZ[i] >> 8);
        let nbx = world_to_block_x(nx);
        let nbz = world_to_block_z(nz);
        let nwy = world_to_block_y(Y[i] + 4);
        if is_water(get_block_i32(nbx, nwy, nbz)) {
            X[i] = nx;
            Z[i] = nz;
            if ridden && (VX[i] != 0 || VZ[i] != 0) {
                WAKE_T = WAKE_T.wrapping_add(1);
                if WAKE_T & 7 == 0 {
                    crate::spawn_particles(
                        X[i] - ((VX[i] >> 8) * 3),
                        Y[i] + 4,
                        Z[i] - ((VZ[i] >> 8) * 3),
                        (190, 220, 240),
                        2,
                        WAKE_T as u32,
                        10,
                    );
                }
            }
        } else {
            VX[i] = 0;
            VZ[i] = 0;
        }
        if ridden {
            player.x = X[i];
            player.y = Y[i] + 14;
            player.z = Z[i];
            player.vy = 0;
            player.on_ground = true;
            let _ = dim;
        }
    }
}

/// A rail cell's connected neighbour in `dir`, shared with block shaping.
fn rail_connect(x: i32, y: i32, z: i32, b: u8, dir: u8) -> Option<(i32, i32, i32)> {
    crate::blocks::rail_connect(x, y, z, b, dir)
}

/// World Y of the track surface in a rail cell at (wx, wz); flat rails sit at
/// the bottom of their cell and slopes interpolate linearly to the high end.
#[optimize(size)]
fn rail_surface_y(b: u8, bx: i32, by: i32, bz: i32, wx: i32, wz: i32) -> i32 {
    let base = by * BLOCK;
    match bstate::rail_state(b) {
        3 => base + (wz - bz * BLOCK).clamp(0, BLOCK),
        4 => base + (wx - bx * BLOCK).clamp(0, BLOCK),
        5 => base + ((bz + 1) * BLOCK - wz).clamp(0, BLOCK),
        6 => base + ((bx + 1) * BLOCK - wx).clamp(0, BLOCK),
        _ => base,
    }
}

#[optimize(size)]
fn find_rail_cell(wx: i32, wz: i32, wy: i32) -> Option<(i32, i32, i32, u8)> {
    let cx = world_to_block_x(wx);
    let cz = world_to_block_z(wz);
    let fy = world_to_block_y(wy);
    let mut best: Option<(i32, (i32, i32, i32, u8))> = None;
    let mut k = 0;
    while k < 3 {
        let cy = if k == 0 {
            fy
        } else if k == 1 {
            fy - 1
        } else {
            fy + 1
        };
        if cy >= 0 && cy < world::CH {
            let b = get_block_i32(cx, cy, cz);
            if bstate::is_rail(b) {
                let sy = rail_surface_y(b, cx, cy, cz, wx, wz);
                let d = (sy - wy).abs();
                if d <= BLOCK && best.map_or(true, |(bd, _)| d < bd) {
                    best = Some((d, (cx, cy, cz, b)));
                }
            }
        }
        k += 1;
    }
    best.map(|(_, c)| c)
}

fn yaw_for_dir(dx: i32, dz: i32) -> u16 {
    if dx > 0 {
        1024
    } else if dx < 0 {
        3072
    } else if dz > 0 {
        0
    } else {
        2048
    }
}

/// Rotate the player toward `target` by a bounded step; returns true when done.
#[optimize(size)]
fn turn_yaw(player: &mut Player, target: u16, step: i32) -> bool {
    let cur = player.yaw as i32;
    let mut diff = ((target as i32) - cur) & 0x0FFF;
    if diff > 2048 {
        diff -= 4096;
    }
    if diff.abs() <= step {
        player.yaw = target & 0x0FFF;
        player.yaw_frac = 0;
        true
    } else {
        player.yaw = ((cur + if diff > 0 { step } else { -step }) & 0x0FFF) as u16;
        player.yaw_frac = 0;
        false
    }
}

#[inline(never)]
#[optimize(size)]
fn step_cart(i: usize, player: &mut Player, forward: i32, strafe: i32, dim: u8) {
    unsafe {
        let Some((mut bx, mut by, mut bz, mut b)) = find_rail_cell(X[i], Z[i], Y[i]) else {
            VX[i] = 0;
            VZ[i] = 0;
            TURNING[i] = false;
            return;
        };
        Y[i] = rail_surface_y(b, bx, by, bz, X[i], Z[i]);
        let ridden = RIDING == i as i8;
        if ridden && TURNING[i] {
            if turn_yaw(player, TURN_TARGET[i], 160) {
                TURNING[i] = false;
            }
        }
        let f = if ridden { forward.clamp(-127, 127) } else { 0 };
        let s = if ridden { strafe.clamp(-127, 127) } else { 0 };
        let (sy, cy) = (
            sincos::sin_q12(player.yaw),
            sincos::cos_q12(player.yaw),
        );
        let ix = sy * f + cy * s;
        let iz = cy * f - sy * s;

        // Starting from rest: pick the connected rail direction closest to the
        // rider's input; on a slope with no input, gravity starts it downhill.
        if VX[i] == 0 && VZ[i] == 0 {
            let mut best_dir = 0xFFu8;
            let mut best_dot = i32::MIN;
            if f != 0 {
                let mut d = 0u8;
                while d < 4 {
                    if rail_connect(bx, by, bz, b, d).is_some() {
                        let dot =
                            ix * bstate::FDX[d as usize] + iz * bstate::FDZ[d as usize];
                        if dot >= best_dot {
                            best_dot = dot;
                            best_dir = d;
                        }
                    }
                    d += 1;
                }
            } else if let Some(sd) = bstate::rail_slope_dir(b) {
                let down = sd ^ 2;
                if rail_connect(bx, by, bz, b, down).is_some() {
                    best_dir = down;
                }
            }
            if best_dir != 0xFF {
                let mag = if f != 0 {
                    f.abs().max(8) * CART_ACCEL_Q8 * 2 / 127
                } else {
                    CART_GRAV_Q8 * 2
                };
                VX[i] = 0;
                VZ[i] = 0;
                match best_dir {
                    0 => VZ[i] = mag,
                    1 => VX[i] = mag,
                    2 => VZ[i] = -mag,
                    _ => VX[i] = -mag,
                }
                YAW[i] = yaw_for_dir(
                    bstate::FDX[best_dir as usize],
                    bstate::FDZ[best_dir as usize],
                );
            }
        }

        // Drag, rider acceleration and slope gravity along the current cell.
        if VX[i] != 0 || VZ[i] != 0 {
            if VX[i] != 0 && VZ[i] != 0 {
                if VX[i].abs() >= VZ[i].abs() {
                    VZ[i] = 0;
                } else {
                    VX[i] = 0;
                }
            }
            let dir = if VX[i] > 0 {
                1u8
            } else if VX[i] < 0 {
                3u8
            } else if VZ[i] > 0 {
                0u8
            } else {
                2u8
            };
            drag(&mut VX[i], CART_DRAG);
            drag(&mut VZ[i], CART_DRAG);
            let mut sp = if VX[i] != 0 { VX[i].abs() } else { VZ[i].abs() };
            let had_over = sp > CART_MAX_Q8;
            // Rider acceleration only up to the normal powered cap; downhill
            // momentum above it is left to drag (and gravity) to bleed off.
            if f != 0 && sp < CART_MAX_Q8 {
                let add = f * CART_ACCEL_Q8 / 127;
                if VX[i] != 0 {
                    VX[i] += axis_sign(VX[i]) * add;
                } else if VZ[i] != 0 {
                    VZ[i] += axis_sign(VZ[i]) * add;
                }
                sp = if VX[i] != 0 { VX[i].abs() } else { VZ[i].abs() };
            }
            let mut on_down = false;
            if let Some(sd) = bstate::rail_slope_dir(b) {
                if dir == sd {
                    let nsp = sp - CART_GRAV_Q8;
                    let sign = if VX[i] != 0 {
                        axis_sign(VX[i])
                    } else {
                        axis_sign(VZ[i])
                    };
                    if nsp <= 0 {
                        VX[i] = 0;
                        VZ[i] = 0;
                        sp = 0;
                    } else {
                        if VX[i] != 0 {
                            VX[i] = sign * nsp;
                        } else {
                            VZ[i] = sign * nsp;
                        }
                        sp = nsp;
                    }
                } else if dir == (sd ^ 2) {
                    on_down = true;
                    let nsp = (sp + CART_GRAV_Q8).min(CART_GRAV_CAP_Q8);
                    let sign = if VX[i] != 0 {
                        axis_sign(VX[i])
                    } else {
                        axis_sign(VZ[i])
                    };
                    if VX[i] != 0 {
                        VX[i] = sign * nsp;
                    } else {
                        VZ[i] = sign * nsp;
                    }
                    sp = nsp;
                }
            }
            let limit = if on_down || had_over {
                CART_GRAV_CAP_Q8
            } else {
                CART_MAX_Q8
            };
            if sp > limit {
                let sign = if VX[i] != 0 {
                    axis_sign(VX[i])
                } else {
                    axis_sign(VZ[i])
                };
                if VX[i] != 0 {
                    VX[i] = sign * limit;
                } else {
                    VZ[i] = sign * limit;
                }
                sp = limit;
            }
            if f == 0 && !on_down && sp < CART_STOP_Q8 {
                VX[i] = 0;
                VZ[i] = 0;
            }
        }

        // At cell centre with no straight rail ahead, turn onto a perpendicular
        // connected rail (an L corner); slopes do not turn mid-cell.
        let cx = bx * BLOCK + BLOCK / 2;
        let cz = bz * BLOCK + BLOCK / 2;
        if VX[i] != 0 || VZ[i] != 0 {
            let dir = if VX[i] > 0 {
                1u8
            } else if VX[i] < 0 {
                3u8
            } else if VZ[i] > 0 {
                0u8
            } else {
                2u8
            };
            let passed = match dir {
                1 => X[i] >= cx,
                3 => X[i] <= cx,
                0 => Z[i] >= cz,
                _ => Z[i] <= cz,
            };
            if passed && rail_connect(bx, by, bz, b, dir).is_none() {
                let p1 = (dir + 1) & 3;
                let p2 = (dir + 3) & 3;
                let mut chosen = 0xFFu8;
                let mut best_dot = i32::MIN;
                let mut k = 0u8;
                while k < 2 {
                    let d = if k == 0 { p1 } else { p2 };
                    if rail_connect(bx, by, bz, b, d).is_some() {
                        let dot =
                            ix * bstate::FDX[d as usize] + iz * bstate::FDZ[d as usize];
                        if dot > best_dot {
                            best_dot = dot;
                            chosen = d;
                        }
                    }
                    k += 1;
                }
                if chosen != 0xFF {
                    let speed = if VX[i] != 0 {
                        VX[i].abs().max(16)
                    } else {
                        VZ[i].abs().max(16)
                    };
                    X[i] = cx;
                    Z[i] = cz;
                    VX[i] = 0;
                    VZ[i] = 0;
                    match chosen {
                        0 => VZ[i] = speed,
                        1 => VX[i] = speed,
                        2 => VZ[i] = -speed,
                        _ => VX[i] = -speed,
                    }
                    let target = yaw_for_dir(
                        bstate::FDX[chosen as usize],
                        bstate::FDZ[chosen as usize],
                    );
                    YAW[i] = target;
                    if ridden {
                        TURN_TARGET[i] = target;
                        TURNING[i] = true;
                    }
                } else {
                    VX[i] = 0;
                    VZ[i] = 0;
                }
            }
        }

        // Move along the chosen axis; cross into the next rail cell only when
        // its port matches, otherwise stop at the cell centre.
        if VX[i] != 0 || VZ[i] != 0 {
            let dir = if VX[i] > 0 {
                1u8
            } else if VX[i] < 0 {
                3u8
            } else if VZ[i] > 0 {
                0u8
            } else {
                2u8
            };
            let mut nx = X[i];
            let mut nz = Z[i];
            if VX[i] != 0 {
                nx += VX[i] >> 8;
            } else {
                nz += VZ[i] >> 8;
            }
            let nbx = world_to_block_x(nx);
            let nbz = world_to_block_z(nz);
            if nbx != bx || nbz != bz {
                if let Some((tx, ty, tz)) = rail_connect(bx, by, bz, b, dir) {
                    if tx == nbx && tz == nbz {
                        X[i] = nx;
                        Z[i] = nz;
                        bx = tx;
                        by = ty;
                        bz = tz;
                        b = get_block_i32(bx, by, bz);
                        let ccx = bx * BLOCK + BLOCK / 2;
                        let ccz = bz * BLOCK + BLOCK / 2;
                        if VX[i] != 0 {
                            Z[i] = ccz;
                        } else {
                            X[i] = ccx;
                        }
                        Y[i] = rail_surface_y(b, bx, by, bz, X[i], Z[i]);
                    } else {
                        VX[i] = 0;
                        VZ[i] = 0;
                        X[i] = cx;
                        Z[i] = cz;
                    }
                } else {
                    VX[i] = 0;
                    VZ[i] = 0;
                    X[i] = cx;
                    Z[i] = cz;
                }
            } else {
                X[i] = nx;
                Z[i] = nz;
                if VX[i] != 0 {
                    Z[i] = cz;
                } else {
                    X[i] = cx;
                }
                Y[i] = rail_surface_y(b, bx, by, bz, X[i], Z[i]);
            }
            if VX[i] != 0 || VZ[i] != 0 {
                if VX[i] != 0 {
                    YAW[i] = yaw_for_dir(axis_sign(VX[i]), 0);
                } else {
                    YAW[i] = yaw_for_dir(0, axis_sign(VZ[i]));
                }
            }
        }

        if ridden {
            player.x = X[i];
            player.y = Y[i] + 10;
            player.z = Z[i];
            player.vy = 0;
            player.on_ground = true;
            let _ = dim;
        }
    }
}

/// Tail save section: count u8, then 16-byte records
/// (dim u8, kind u8, yaw u16, x i32, y i32, z i32).
pub fn save(out: &mut [u8]) -> usize {
    unsafe {
        let mut n = 0u8;
        let mut at = 1usize;
        let mut i = 0;
        while i < MAX_VEH {
            if USED[i] && at + REC_BYTES <= out.len() {
                out[at] = DIM[i];
                out[at + 1] = KIND[i];
                let yaw = YAW[i].to_le_bytes();
                out[at + 2] = yaw[0];
                out[at + 3] = yaw[1];
                let xb = X[i].to_le_bytes();
                let yb = Y[i].to_le_bytes();
                let zb = Z[i].to_le_bytes();
                out[at + 4..at + 8].copy_from_slice(&xb);
                out[at + 8..at + 12].copy_from_slice(&yb);
                out[at + 12..at + 16].copy_from_slice(&zb);
                at += REC_BYTES;
                n += 1;
            }
            i += 1;
        }
        if out.is_empty() {
            return 0;
        }
        out[0] = n;
        at
    }
}

pub fn load(src: &[u8]) {
    reset();
    if src.is_empty() {
        return;
    }
    let count = (src[0] as usize).min(MAX_VEH);
    let mut at = 1usize;
    let mut r = 0;
    while r < count {
        if at + REC_BYTES > src.len() {
            break;
        }
        let dim = src[at];
        let kind = src[at + 1];
        if dim <= world::DIM_VOID && kind <= KIND_CART {
            if let Some(i) = find_free() {
                let yaw = u16::from_le_bytes([src[at + 2], src[at + 3]]);
                let x = i32::from_le_bytes([src[at + 4], src[at + 5], src[at + 6], src[at + 7]]);
                let y = i32::from_le_bytes([src[at + 8], src[at + 9], src[at + 10], src[at + 11]]);
                let z = i32::from_le_bytes([src[at + 12], src[at + 13], src[at + 14], src[at + 15]]);
                unsafe {
                    USED[i] = true;
                    DIM[i] = dim;
                    KIND[i] = kind;
                    YAW[i] = yaw & 0x0FFF;
                    X[i] = x;
                    Y[i] = y;
                    Z[i] = z;
                    VX[i] = 0;
                    VZ[i] = 0;
                }
            }
        }
        at += REC_BYTES;
        r += 1;
    }
}

/// Draw the current dimension's vehicles.
#[inline(never)]
#[optimize(size)]
pub fn render(cam: &Camera, count: &mut usize) {
    let dim = world::dimension();
    let mut i = 0;
    while i < MAX_VEH {
        if unsafe { USED[i] && DIM[i] == dim } {
            let (x, y, z) = (unsafe { X[i] }, unsafe { Y[i] }, unsafe { Z[i] });
            let yaw = unsafe { YAW[i] };
            let (sy, cy) = (sincos::sin_q12(yaw), sincos::cos_q12(yaw));
            let along_x = sy.abs() >= cy.abs();
            let kind = unsafe { KIND[i] };
            if kind == KIND_BOAT {
                let wood = (150, 105, 62);
                let dark = (105, 72, 42);
                if along_x {
                    emit_box(cam, x - 32, y + 2, z - 20, x + 32, y + 14, z + 20, wood, count);
                    emit_box(cam, x - 24, y + 10, z - 14, x + 24, y + 16, z + 14, dark, count);
                } else {
                    emit_box(cam, x - 20, y + 2, z - 32, x + 20, y + 14, z + 32, wood, count);
                    emit_box(cam, x - 14, y + 10, z - 24, x + 14, y + 16, z + 24, dark, count);
                }
            } else {
                // An open iron tub on its rails: a floor, two long sides and
                // two ends, so there is an inside to sit in.
                let iron = (156, 160, 168);
                let dark = (78, 82, 90);
                let (_, fx, fz) = facing_axis(bstate::facing_of_yaw(yaw));
                unsafe { crate::BOX_BIAS = 72 };
                for (fwd, side, hf, hs, y0, y1, c) in [
                    (0, 0, 28, 20, 5, 9, dark),
                    (0, -20, 32, 3, 4, 34, iron),
                    (0, 20, 32, 3, 4, 34, iron),
                    (-29, 0, 3, 17, 4, 34, iron),
                    (29, 0, 3, 17, 4, 34, iron),
                ] {
                    emit_facing_box(cam, x, z, fx, fz, fwd, side, hf, hs, y + y0, y + y1, c, count);
                }
                unsafe { crate::BOX_BIAS = 0 };
            }
        }
        i += 1;
    }
}
