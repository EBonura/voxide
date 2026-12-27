//! Slot-based item stacks and the player inventory model for the Minecraft-style
//! inventory redesign (see `docs/SLOT-INVENTORY.md`).
//!
//! This module is pure data and fixed-size logic with no heap and no PS1/PC
//! dependencies, so the host tests can compile it standalone. It is the shared
//! foundation for the later save v25 migration, gameplay and UI integration.
//!
//! Layout:
//! * `slots[0..9]`   hotbar
//! * `slots[9..36]`  main storage
//! * `armor[0..4]`   helmet, chestplate, leggings, boots
//! * `offhand`       single real stack
//!
//! Tools are real item ids in the reserved range just above the block-state
//! palette and below the recipe-output sentinels (`217..232`). They stay out of
//! the world-cell id space (`128..216`) and the sentinel space (`247..255`).

pub const AIR: u8 = 0;

pub const MAX_STACK: u8 = 64;
pub const HOTBAR_SLOTS: usize = 9;
pub const MAIN_SLOTS: usize = 27;
pub const INV_SLOTS: usize = HOTBAR_SLOTS + MAIN_SLOTS;
pub const ARMOR_SLOTS: usize = 4;
pub const CHEST_SLOTS: usize = 27;
/// Chests pack a double standard stack in each slot (up to 127 items), keeping
/// their 27-slot save record unchanged while doubling chest capacity. Taking
/// into the normal 64-item inventory splits off a normal stack.
pub const CHEST_STACK: u8 = 127;
/// Old count-per-kind inventory id space (`BLOCK_KINDS`).
pub const LEGACY_KINDS: usize = 128;

/// First free item id above the current block-state palette (`EXT0 128 +
/// old ext ids ended at 216; 1.1 rail states are 233..237`). Keep this in sync with `bstate`; `main.rs` has a
/// compile-time check.
pub const TOOL_ITEM_BASE: u8 = 217;
pub const TOOL_ITEM_COUNT: u8 = 16;

/// Tool classes, matching the existing TOOL_* order in main.rs.
pub const TOOL_NONE: u8 = 0;
pub const TOOL_PICK: u8 = 1;
pub const TOOL_AXE: u8 = 2;
pub const TOOL_SHOVEL: u8 = 3;
pub const TOOL_SWORD: u8 = 4;

/// Tool durability by tier, wood / stone / iron / diamond.
pub const TOOL_DUR: [u16; 5] = [0, 59, 131, 250, 1561];

const ARMOR0: u8 = 94;
const ARMOR_KINDS: u8 = 8;
/// Armor durability per piece (helmet, chestplate, leggings, boots), iron and
/// diamond.
pub const ARMOR_DUR: [[u16; 4]; 2] = [[165, 240, 225, 195], [363, 528, 495, 429]];

const BOW: u8 = 30;
const FISHING_ROD: u8 = 39;
const BOAT: u8 = 123;
const MINECART: u8 = 124;
const FLINT_STEEL: u8 = 76;
const POTION_AWKARD: u8 = 79;
const POTION_FIRE: u8 = 83;
/// Durable non-tool items: (item id, max uses).
pub const ITEM_DUR: [(u8, u16); 3] = [(BOW, 384), (FISHING_ROD, 64), (FLINT_STEEL, 64)];

/// The real item id for a tool class (1..4) and tier (1..4), or AIR when the
/// class/tier is none/invalid.
pub const fn tool_item(class: u8, tier: u8) -> u8 {
    if class < TOOL_PICK || class > TOOL_SWORD || tier == 0 || tier > 4 {
        AIR
    } else {
        TOOL_ITEM_BASE + (class - 1) * 4 + (tier - 1)
    }
}

/// `(class, tier)` for a tool item id, or None.
pub const fn tool_item_info(item: u8) -> Option<(u8, u8)> {
    if item < TOOL_ITEM_BASE || item >= TOOL_ITEM_BASE + TOOL_ITEM_COUNT {
        None
    } else {
        let n = item - TOOL_ITEM_BASE;
        Some((TOOL_PICK + n / 4, 1 + n % 4))
    }
}

pub const fn is_tool_item(item: u8) -> bool {
    item >= TOOL_ITEM_BASE && item < TOOL_ITEM_BASE + TOOL_ITEM_COUNT
}

pub const fn is_armor_item(item: u8) -> bool {
    item >= ARMOR0 && item < ARMOR0 + ARMOR_KINDS
}

/// `(tier, slot)` for an armor item id, or None.
pub const fn armor_item_info(item: u8) -> Option<(usize, usize)> {
    if !is_armor_item(item) {
        None
    } else {
        let k = (item - ARMOR0) as usize;
        Some((k / 4, k % 4))
    }
}

/// Whether armour slot `slot` (helmet, chestplate, leggings, boots) may hold
/// `item`: only the piece made for it.
pub const fn armor_slot_takes(slot: usize, item: u8) -> bool {
    match armor_item_info(item) {
        Some((_, s)) => s == slot,
        None => false,
    }
}

/// Whether `item` is an id that may appear in an inventory stack. Empty (`0`)
/// and block/item kinds `1..=127` are valid; block-state extension ids
/// `128..=216` and recipe-output sentinels `247..=255` are not.
pub const fn is_valid_item(item: u8) -> bool {
    item == AIR || item < 128 || is_tool_item(item)
}

const fn item_is_durable(item: u8) -> bool {
    if is_tool_item(item) {
        return true;
    }
    if is_armor_item(item) {
        return true;
    }
    let mut i = 0;
    while i < ITEM_DUR.len() {
        if ITEM_DUR[i].0 == item {
            return true;
        }
        i += 1;
    }
    false
}

/// Maximum stack size for an item id.
pub const fn item_max_stack(item: u8) -> u8 {
    if item == AIR || !is_valid_item(item) {
        return 0;
    }
    if is_tool_item(item)
        || is_armor_item(item)
        || item_is_durable(item)
        || item == BOAT
        || item == MINECART
    {
        return 1;
    }
    if item >= POTION_AWKARD && item <= POTION_FIRE {
        return 1;
    }
    MAX_STACK
}

/// Maximum uses for a durable item, 0 for a non-durable item.
pub const fn item_max_durability(item: u8) -> u16 {
    if let Some((_, tier)) = tool_item_info(item) {
        return TOOL_DUR[tier as usize];
    }
    if let Some((tier, slot)) = armor_item_info(item) {
        return ARMOR_DUR[tier][slot];
    }
    let mut i = 0;
    while i < ITEM_DUR.len() {
        if ITEM_DUR[i].0 == item {
            return ITEM_DUR[i].1;
        }
        i += 1;
    }
    0
}

/// One real inventory stack: item id, count, and remaining uses for durable
/// items. Size is pinned to 4 bytes for straightforward save records.
#[repr(C)]
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct ItemStack {
    pub item: u8,
    pub count: u8,
    pub durability: u16,
}

const _: () = assert!(core::mem::size_of::<ItemStack>() == 4);

impl ItemStack {
    pub const EMPTY: ItemStack = ItemStack {
        item: AIR,
        count: 0,
        durability: 0,
    };

    /// A fresh stack of `item`; durable items start at full durability.
    pub const fn new(item: u8, count: u8) -> Self {
        if item == AIR || count == 0 || !is_valid_item(item) {
            return Self::EMPTY;
        }
        let max = item_max_stack(item);
        let c = if count > max { max } else { count };
        Self {
            item,
            count: c,
            durability: if item_is_durable(item) {
                item_max_durability(item)
            } else {
                0
            },
        }
    }

    /// A stack with an explicit remaining durability. A durable item with zero
    /// remaining uses is treated as broken/empty; non-durable items ignore the
    /// argument.
    pub const fn with_durability(item: u8, count: u8, durability: u16) -> Self {
        if item == AIR || count == 0 || !is_valid_item(item) {
            return Self::EMPTY;
        }
        let max = item_max_stack(item);
        let c = if count > max { max } else { count };
        if item_is_durable(item) {
            let md = item_max_durability(item);
            if durability == 0 {
                return Self::EMPTY;
            }
            Self {
                item,
                count: c,
                durability: if durability > md { md } else { durability },
            }
        } else {
            Self {
                item,
                count: c,
                durability: 0,
            }
        }
    }

    pub const fn is_empty(&self) -> bool {
        self.item == AIR || self.count == 0
    }

    pub const fn max_stack(&self) -> u8 {
        item_max_stack(self.item)
    }

    /// Whether two stacks can merge into one slot (same item; durable items are
    /// never stackable here, and stackable items carry durability 0).
    pub const fn matches(&self, other: &Self) -> bool {
        self.item == other.item
            && !self.is_empty()
            && !other.is_empty()
            && self.durability == other.durability
    }

    /// Add `n` items to this stack, returning the number that did not fit.
    #[cfg_attr(not(test), optimize(size))]
    pub fn add_count(&mut self, n: u16) -> u16 {
        if self.is_empty() || n == 0 {
            return n;
        }
        let max = self.max_stack() as u16;
        let cur = self.count as u16;
        let room = max.saturating_sub(cur);
        let take = if n < room { n } else { room };
        self.count = (cur + take) as u8;
        n - take
    }

    /// Remove up to `n` items from this stack into a new stack (same item and
    /// durability). This stack becomes empty when all are taken.
    #[cfg_attr(not(test), optimize(size))]
    pub fn split(&mut self, n: u8) -> Self {
        if self.is_empty() || n == 0 {
            return Self::EMPTY;
        }
        let take = if n > self.count { self.count } else { n };
        let out = Self {
            item: self.item,
            count: take,
            durability: self.durability,
        };
        self.count -= take;
        if self.count == 0 {
            self.item = AIR;
            self.durability = 0;
        }
        out
    }

    /// Take half of the stack (rounded up), matching the console slot-half
    /// action.
    #[cfg_attr(not(test), optimize(size))]
    pub fn split_half(&mut self) -> Self {
        let n = ((self.count as u16) + 1) / 2;
        self.split(n as u8)
    }

    /// Spend `uses` durability. Returns true when the item broke and the stack
    /// became empty. Non-durable items ignore this.
    #[cfg_attr(not(test), optimize(size))]
    pub fn damage(&mut self, uses: u16) -> bool {
        if self.is_empty() || uses == 0 || !item_is_durable(self.item) {
            return false;
        }
        let md = item_max_durability(self.item);
        if self.durability == 0 || self.durability > md {
            self.durability = md;
        }
        self.durability = self.durability.saturating_sub(uses);
        if self.durability == 0 {
            *self = Self::EMPTY;
            true
        } else {
            false
        }
    }

    /// Little-endian 4-byte save record form.
    #[cfg_attr(not(test), optimize(size))]
    pub fn to_bytes(self) -> [u8; 4] {
        let d = self.durability.to_le_bytes();
        [self.item, self.count, d[0], d[1]]
    }

    /// Decode a 4-byte save record; invalid ids/counts become empty rather
    /// than poisoning the inventory.
    #[cfg_attr(not(test), optimize(size))]
    pub fn from_bytes(b: [u8; 4]) -> Self {
        let d = u16::from_le_bytes([b[2], b[3]]);
        if b[0] == AIR || b[1] == 0 || !is_valid_item(b[0]) {
            Self::EMPTY
        } else if item_is_durable(b[0]) {
            Self::with_durability(b[0], b[1], d)
        } else {
            Self::new(b[0], b[1])
        }
    }

    /// Decode a chest slot's 4-byte record, preserving an over-64 stack up to
    /// [`CHEST_STACK`] for stackable items.
    #[cfg_attr(not(test), optimize(size))]
    pub fn from_chest_bytes(b: [u8; 4]) -> Self {
        let d = u16::from_le_bytes([b[2], b[3]]);
        if b[0] == AIR || b[1] == 0 || !is_valid_item(b[0]) {
            Self::EMPTY
        } else if item_is_durable(b[0]) {
            Self::with_durability(b[0], b[1], d)
        } else {
            Self {
                item: b[0],
                count: b[1].min(CHEST_STACK),
                durability: 0,
            }
        }
    }
}

/// Add a stack to any fixed slot array (player storage or a chest): merge into
/// matching stacks first, then fill empty slots in order. Returns leftovers.
/// Chest slots accept double stacks up to [`CHEST_STACK`] for stackable items.
#[inline(never)]
#[cfg_attr(not(test), optimize(size))]
fn add_stack_to_slots_cap(slots: &mut [ItemStack], mut stack: ItemStack, chest: bool) -> ItemStack {
    if stack.is_empty() {
        return ItemStack::EMPTY;
    }
    let max = stack.max_stack();
    let cap = if chest && max > 1 { CHEST_STACK } else { max };
    let mut i = 0;
    while i < slots.len() {
        if slots[i].matches(&stack) && slots[i].count < cap {
            let room = cap.saturating_sub(slots[i].count) as u16;
            let take = (stack.count as u16).min(room) as u8;
            slots[i].count += take;
            stack.count -= take;
            if stack.count == 0 {
                return ItemStack::EMPTY;
            }
        }
        i += 1;
    }
    i = 0;
    while i < slots.len() {
        if slots[i].is_empty() {
            let room = if stack.count > cap { cap } else { stack.count };
            slots[i] = ItemStack {
                item: stack.item,
                count: room,
                durability: stack.durability,
            };
            stack.count -= room;
            if stack.count == 0 {
                return ItemStack::EMPTY;
            }
        }
        i += 1;
    }
    stack
}

#[inline(never)]
#[cfg_attr(not(test), optimize(size))]
pub fn add_stack_to_slots(slots: &mut [ItemStack], stack: ItemStack) -> ItemStack {
    add_stack_to_slots_cap(slots, stack, false)
}

/// Move a stack into chest slots, topping up matching double stacks to
/// [`CHEST_STACK`] before using empty slots.
#[inline(never)]
#[cfg_attr(not(test), optimize(size))]
pub fn add_stack_to_chest_slots(slots: &mut [ItemStack], stack: ItemStack) -> ItemStack {
    add_stack_to_slots_cap(slots, stack, true)
}

/// Number of `item` in a slot slice.
#[cfg_attr(not(test), optimize(size))]
pub fn count_item_in_slots(slots: &[ItemStack], item: u8) -> u16 {
    if item == AIR {
        return 0;
    }
    let mut n = 0u16;
    let mut i = 0;
    while i < slots.len() {
        if slots[i].item == item && !slots[i].is_empty() {
            n += slots[i].count as u16;
        }
        i += 1;
    }
    n
}

/// Remove up to `count` of `item` from a slot slice in order.
#[cfg_attr(not(test), optimize(size))]
pub fn remove_item_from_slots(slots: &mut [ItemStack], item: u8, count: u16) -> u16 {
    if item == AIR || count == 0 {
        return 0;
    }
    let mut removed = 0u16;
    let mut i = 0;
    while i < slots.len() && removed < count {
        if slots[i].item == item && !slots[i].is_empty() {
            let have = slots[i].count as u16;
            let take = if have < count - removed {
                have
            } else {
                count - removed
            };
            let _ = slots[i].split(take as u8);
            removed += take;
        }
        i += 1;
    }
    removed
}

/// Old count-per-kind player state, as read from a v1..v24 save, in the shape
/// the migration needs. `tool_tiers`/`tool_dur` are pick, axe, shovel, sword;
/// `worn`/`armor_dur` are helmet, chestplate, leggings, boots; `item_dur` is
/// bow, fishing rod, flint and steel.
pub struct LegacyPlayer {
    pub counts: [u16; LEGACY_KINDS],
    pub hotbar: [u8; HOTBAR_SLOTS],
    pub selected: u8,
    pub tool_tiers: [u8; 4],
    pub tool_dur: [u16; 4],
    pub worn: [u8; ARMOR_SLOTS],
    pub armor_dur: [u16; ARMOR_SLOTS],
    pub offhand: u8,
    pub item_dur: [u16; 3],
}

const LEGACY_TOOL_CLASSES: [u8; 4] = [TOOL_PICK, TOOL_AXE, TOOL_SHOVEL, TOOL_SWORD];

fn legacy_item_durability(item: u8, item_dur: &[u16; 3]) -> u16 {
    let max = item_max_durability(item);
    if max == 0 {
        return 0;
    }
    let mut i = 0;
    while i < item_dur.len() {
        if ITEM_DUR[i].0 == item {
            let d = item_dur[i];
            return if d == 0 || d > max { max } else { d };
        }
        i += 1;
    }
    max
}

/// Migrate an old count-per-kind player into real slots:
/// 1. preserve old hotbar kinds in the same hotbar positions (one stack each,
///    up to max stack),
/// 2. preserve the off-hand kind in the off-hand stack,
/// 3. spill remaining counts into main storage (first free slots, splitting at
///    max stack),
/// 4. turn each owned tool tier/durability into one real tool item,
/// 5. turn worn armor/durability into armor-slot stacks.
///
/// Old item counts beyond what fits in 36 stacks are returned as leftovers
/// (the caller can log/drop them); tools never stack, so a second stack of a
/// tool is not expected from the old model.
#[cfg_attr(not(test), optimize(size))]
pub fn migrate_legacy(legacy: &LegacyPlayer) -> (SlotInventory, [u16; LEGACY_KINDS]) {
    let mut inv = SlotInventory::new();
    inv.selected = (legacy.selected as usize % HOTBAR_SLOTS) as u8;
    let mut rem = legacy.counts;

    // Old hotbar references: place one stack of each kind in its slot.
    let mut h = 0usize;
    while h < HOTBAR_SLOTS {
        let item = legacy.hotbar[h];
        if item != AIR && item < LEGACY_KINDS as u8 && rem[item as usize] > 0 {
            let max = item_max_stack(item) as u16;
            let take = rem[item as usize].min(max) as u8;
            let d = legacy_item_durability(item, &legacy.item_dur);
            let stack = if item_max_durability(item) != 0 {
                ItemStack::with_durability(item, take, d)
            } else {
                ItemStack::new(item, take)
            };
            inv.slots[h] = stack;
            rem[item as usize] -= take as u16;
        }
        h += 1;
    }

    // Old off-hand references the same count pool; move one stack there. If
    // the hotbar already took every one of that kind, split one back out so
    // the off-hand item is not lost (old hotbar slots and off-hand shared the
    // per-kind count).
    let off = legacy.offhand;
    if off != AIR && off < LEGACY_KINDS as u8 && rem[off as usize] == 0 {
        let mut i = 0usize;
        while i < INV_SLOTS {
            let st = inv.slots[i];
            if st.item == off && !st.is_empty() {
                if st.count > 1 {
                    inv.slots[i].count -= 1;
                } else {
                    inv.slots[i] = ItemStack::EMPTY;
                }
                rem[off as usize] = 1;
                break;
            }
            i += 1;
        }
    }
    if off != AIR && off < LEGACY_KINDS as u8 && rem[off as usize] > 0 {
        let max = item_max_stack(off) as u16;
        let take = rem[off as usize].min(max) as u8;
        let d = legacy_item_durability(off, &legacy.item_dur);
        inv.offhand = if item_max_durability(off) != 0 {
            ItemStack::with_durability(off, take, d)
        } else {
            ItemStack::new(off, take)
        };
        rem[off as usize] -= take as u16;
    }

    // Remaining item counts go to main storage in id order; one stack per
    // chunk of max_stack, merging with any matching stack already there.
    let mut item = 1u8;
    while (item as usize) < LEGACY_KINDS {
        let mut n = rem[item as usize];
        while n > 0 {
            let max = item_max_stack(item) as u16;
            if max == 0 {
                break;
            }
            let take = n.min(max) as u8;
            let d = legacy_item_durability(item, &legacy.item_dur);
            let stack = if item_max_durability(item) != 0 {
                ItemStack::with_durability(item, take, d)
            } else {
                ItemStack::new(item, take)
            };
            let before = stack.count as u16;
            let left = add_stack_to_slots(&mut inv.slots[HOTBAR_SLOTS..], stack);
            n -= before - left.count as u16;
            if !left.is_empty() {
                break;
            }
        }
        rem[item as usize] = n;
        item += 1;
    }

    // Tools become real items; old durability 0 meant fresh/full.
    let mut t = 0usize;
    while t < 4 {
        let tier = legacy.tool_tiers[t];
        if tier > 0 && tier <= 4 {
            let item = tool_item(LEGACY_TOOL_CLASSES[t], tier);
            let max = item_max_durability(item);
            let d = legacy.tool_dur[t];
            let d = if d == 0 || d > max { max } else { d };
            let left = inv.add_stack(ItemStack::with_durability(item, 1, d));
            if !left.is_empty() {
                // No room: keep the tool in the first slot's place only if we
                // can; the caller can report leftover via the return path later.
                // For the foundation, leave the inventory unchanged and drop it.
            }
        }
        t += 1;
    }

    // Worn armor becomes armor-slot stacks. A worn piece with 0 uses was
    // already treated as broken/absent by old loaders.
    let mut a = 0usize;
    while a < ARMOR_SLOTS {
        let item = legacy.worn[a];
        if is_armor_item(item) {
            if let Some((tier, slot)) = armor_item_info(item) {
                if slot == a && legacy.armor_dur[a] > 0 {
                    inv.armor[a] = ItemStack::with_durability(item, 1, legacy.armor_dur[a]);
                    let _ = tier;
                }
            }
        }
        a += 1;
    }
    (inv, rem)
}

/// Fixed-width save records for the v25 slot inventory sections.
pub const SLOT_RECORD_BYTES: usize = 4;
/// 36 storage/hotbar stacks + 4 armor stacks + 1 off-hand stack.
pub const PLAYER_SLOTS_BYTES: usize = (INV_SLOTS + ARMOR_SLOTS + 1) * SLOT_RECORD_BYTES;
/// One 27-slot chest.
pub const CHEST_SLOTS_BYTES: usize = CHEST_SLOTS * SLOT_RECORD_BYTES;

fn put_stack(out: &mut [u8], at: usize, stack: ItemStack) {
    out[at..at + SLOT_RECORD_BYTES].copy_from_slice(&stack.to_bytes());
}

fn get_stack(buf: &[u8], at: usize) -> ItemStack {
    ItemStack::from_bytes([
        buf[at],
        buf[at + 1],
        buf[at + 2],
        buf[at + 3],
    ])
}

/// Write the player's 36 slots, 4 armor stacks and off-hand as fixed 4-byte
/// records (selected hotbar index is stored separately in the save header).
#[cfg_attr(not(test), optimize(size))]
pub fn write_player_slots(inv: &SlotInventory, out: &mut [u8]) -> bool {
    if out.len() < PLAYER_SLOTS_BYTES {
        return false;
    }
    let mut at = 0usize;
    let mut i = 0usize;
    while i < INV_SLOTS {
        put_stack(out, at, inv.slots[i]);
        at += SLOT_RECORD_BYTES;
        i += 1;
    }
    i = 0;
    while i < ARMOR_SLOTS {
        put_stack(out, at, inv.armor[i]);
        at += SLOT_RECORD_BYTES;
        i += 1;
    }
    put_stack(out, at, inv.offhand);
    true
}

/// Decode the player's v25 slot records; `selected` comes from the save
/// header. Invalid records decode as empty stacks.
#[cfg_attr(not(test), optimize(size))]
pub fn read_player_slots(buf: &[u8], selected: u8) -> Option<SlotInventory> {
    if buf.len() < PLAYER_SLOTS_BYTES {
        return None;
    }
    let mut inv = SlotInventory::new();
    let mut at = 0usize;
    let mut i = 0usize;
    while i < INV_SLOTS {
        inv.slots[i] = get_stack(buf, at);
        at += SLOT_RECORD_BYTES;
        i += 1;
    }
    i = 0;
    while i < ARMOR_SLOTS {
        inv.armor[i] = get_stack(buf, at);
        at += SLOT_RECORD_BYTES;
        i += 1;
    }
    inv.offhand = get_stack(buf, at);
    inv.selected = (selected as usize % HOTBAR_SLOTS) as u8;
    Some(inv)
}

/// Write one 27-slot chest as fixed 4-byte stack records.
#[cfg_attr(not(test), optimize(size))]
pub fn write_chest_slots(slots: &[ItemStack; CHEST_SLOTS], out: &mut [u8]) -> bool {
    if out.len() < CHEST_SLOTS_BYTES {
        return false;
    }
    let mut i = 0usize;
    while i < CHEST_SLOTS {
        put_stack(out, i * SLOT_RECORD_BYTES, slots[i]);
        i += 1;
    }
    true
}

/// Decode one 27-slot chest from v25 records.
#[cfg_attr(not(test), optimize(size))]
pub fn read_chest_slots(buf: &[u8]) -> Option<[ItemStack; CHEST_SLOTS]> {
    if buf.len() < CHEST_SLOTS_BYTES {
        return None;
    }
    let mut slots = [ItemStack::EMPTY; CHEST_SLOTS];
    let mut i = 0usize;
    while i < CHEST_SLOTS {
        let at = i * SLOT_RECORD_BYTES;
        slots[i] = ItemStack::from_chest_bytes([
            buf[at],
            buf[at + 1],
            buf[at + 2],
            buf[at + 3],
        ]);
        i += 1;
    }
    Some(slots)
}

/// Migrate an old count-per-kind chest table into 27 slot stacks, in ascending
/// item id order and split at max stack size. Any old counts beyond 27 stacks
/// are returned as leftovers.
#[cfg_attr(not(test), optimize(size))]
pub fn migrate_legacy_chest(counts: &[u16; LEGACY_KINDS]) -> ([ItemStack; CHEST_SLOTS], [u16; LEGACY_KINDS]) {
    let mut slots = [ItemStack::EMPTY; CHEST_SLOTS];
    let mut rem = *counts;
    let mut item = 1u8;
    while (item as usize) < LEGACY_KINDS {
        let mut n = rem[item as usize];
        while n > 0 {
            let max = item_max_stack(item) as u16;
            if max == 0 {
                break;
            }
            let take = n.min(max) as u8;
            let stack = ItemStack::new(item, take);
            let before = stack.count as u16;
            let left = add_stack_to_slots(&mut slots, stack);
            n -= before - left.count as u16;
            if !left.is_empty() {
                break;
            }
        }
        rem[item as usize] = n;
        item += 1;
    }
    (slots, rem)
}

/// Temporary reverse bridge for the old runtime model while the UI/gameplay
/// are being migrated to slots: flatten a v25 inventory back into old
/// count-per-kind inventories, tool tiers and worn armor. Tools in the hotbar
/// are removed from the old hotbar reference (the old model has a separate
/// equipped-tool slot) and duplicates of the same tool class keep the best
/// tier. This is intentionally lossy for future multi-tool inventories; it is
/// only used until the runtime stores `SlotInventory` directly.
#[cfg_attr(not(test), optimize(size))]
pub fn downgrade_to_legacy(inv: &SlotInventory) -> LegacyPlayer {
    let mut out = LegacyPlayer {
        counts: [0; LEGACY_KINDS],
        hotbar: [AIR; HOTBAR_SLOTS],
        selected: inv.selected % HOTBAR_SLOTS as u8,
        tool_tiers: [0; 4],
        tool_dur: [0; 4],
        worn: [AIR; ARMOR_SLOTS],
        armor_dur: [0; ARMOR_SLOTS],
        offhand: AIR,
        item_dur: [0; 3],
    };
    let mut add_count = |item: u8, count: u8| {
        if item != AIR && (item as usize) < LEGACY_KINDS {
            let c = out.counts[item as usize].saturating_add(count as u16);
            out.counts[item as usize] = c;
        }
    };
    let mut i = 0usize;
    while i < INV_SLOTS {
        let stack = inv.slots[i];
        if !stack.is_empty() {
            if let Some((class, tier)) = tool_item_info(stack.item) {
                let k = (class - 1) as usize;
                if tier > out.tool_tiers[k] {
                    out.tool_tiers[k] = tier;
                    out.tool_dur[k] = stack.durability;
                }
            } else {
                add_count(stack.item, stack.count);
                let mut d = 0usize;
                while d < ITEM_DUR.len() {
                    if ITEM_DUR[d].0 == stack.item {
                        out.item_dur[d] = stack.durability;
                    }
                    d += 1;
                }
                if i < HOTBAR_SLOTS {
                    out.hotbar[i] = stack.item;
                }
            }
        }
        i += 1;
    }
    if !inv.offhand.is_empty() && !is_tool_item(inv.offhand.item) {
        out.offhand = inv.offhand.item;
        add_count(inv.offhand.item, inv.offhand.count);
    }
    let mut a = 0usize;
    while a < ARMOR_SLOTS {
        let stack = inv.armor[a];
        if !stack.is_empty() {
            if let Some((_, slot)) = armor_item_info(stack.item) {
                if slot == a {
                    out.worn[a] = stack.item;
                    out.armor_dur[a] = stack.durability;
                } else {
                    add_count(stack.item, stack.count);
                }
            } else {
                add_count(stack.item, stack.count);
            }
        }
        a += 1;
    }
    out
}

/// Flatten a v25 27-slot chest into the old count-per-kind table while the old
/// runtime model still owns chests.
#[cfg_attr(not(test), optimize(size))]
pub fn downgrade_chest_slots(slots: &[ItemStack; CHEST_SLOTS]) -> [u16; LEGACY_KINDS] {
    let mut counts = [0u16; LEGACY_KINDS];
    let mut i = 0usize;
    while i < CHEST_SLOTS {
        let s = slots[i];
        if !s.is_empty() && !is_tool_item(s.item) && (s.item as usize) < LEGACY_KINDS {
            let k = s.item as usize;
            counts[k] = counts[k].saturating_add(s.count as u16);
        }
        i += 1;
    }
    counts
}

/// The player's real slot inventory: 9 hotbar + 27 storage, 4 armor stacks,
/// off-hand stack and selected hotbar index.
#[derive(Copy, Clone, Debug)]
pub struct SlotInventory {
    pub slots: [ItemStack; INV_SLOTS],
    pub armor: [ItemStack; ARMOR_SLOTS],
    pub offhand: ItemStack,
    pub selected: u8,
}

impl SlotInventory {
    pub const fn new() -> Self {
        Self {
            slots: [ItemStack::EMPTY; INV_SLOTS],
            armor: [ItemStack::EMPTY; ARMOR_SLOTS],
            offhand: ItemStack::EMPTY,
            selected: 0,
        }
    }

    pub fn clear(&mut self) {
        *self = Self::new();
    }

    pub fn set_selected(&mut self, index: usize) {
        self.selected = (index % HOTBAR_SLOTS) as u8;
    }

    pub fn selected_stack(&self) -> ItemStack {
        let i = (self.selected as usize) % HOTBAR_SLOTS;
        self.slots[i]
    }

    pub fn selected_stack_mut(&mut self) -> &mut ItemStack {
        let i = (self.selected as usize) % HOTBAR_SLOTS;
        &mut self.slots[i]
    }

    pub fn slot(&self, index: usize) -> ItemStack {
        if index < INV_SLOTS {
            self.slots[index]
        } else {
            ItemStack::EMPTY
        }
    }

    pub fn slot_mut(&mut self, index: usize) -> &mut ItemStack {
        &mut self.slots[if index < INV_SLOTS { index } else { 0 }]
    }

    /// Add a whole stack to the inventory: merge into matching existing stacks
    /// first (hotbar then storage), then fill empty slots in the same order.
    /// Returns the leftover stack that did not fit.
    pub fn add_stack(&mut self, stack: ItemStack) -> ItemStack {
        add_stack_to_slots(&mut self.slots, stack)
    }

    /// Like [`add_stack`](Self::add_stack), but first tops up an existing
    /// matching non-empty off-hand stack if it has room. An empty off-hand is
    /// left alone, so pickups never fill it automatically.
    pub fn add_stack_with_offhand(&mut self, mut stack: ItemStack) -> ItemStack {
        if stack.is_empty() {
            return ItemStack::EMPTY;
        }
        if self.offhand.matches(&stack) && self.offhand.count < self.offhand.max_stack() {
            let left = self.offhand.add_count(stack.count as u16) as u8;
            stack.count = left;
            if stack.count == 0 {
                return ItemStack::EMPTY;
            }
        }
        self.add_stack(stack)
    }

    /// Number of `item` across the 36 main/hotbar slots (not armor/off-hand).
    pub fn count_item(&self, item: u8) -> u16 {
        count_item_in_slots(&self.slots, item)
    }

    /// Remove up to `count` of `item` from the 36 main/hotbar slots (hotbar
    /// first). Returns how many were actually removed.
    pub fn remove_item(&mut self, item: u8, count: u16) -> u16 {
        remove_item_from_slots(&mut self.slots, item, count)
    }
}

impl Default for SlotInventory {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_and_armor_item_ids_are_valid_and_non_overlapping() {
        assert!(TOOL_ITEM_BASE as usize >= 217);
        assert!(TOOL_ITEM_BASE as usize + TOOL_ITEM_COUNT as usize <= 247);
        assert!(is_valid_item(AIR));
        assert!(is_valid_item(1));
        assert!(is_valid_item(127));
        assert!(!is_valid_item(128));
        assert!(!is_valid_item(216));
        assert!(is_valid_item(tool_item(TOOL_PICK, 1)));
        assert!(is_valid_item(tool_item(TOOL_SWORD, 4)));
        assert!(!is_valid_item(233));
        assert!(!is_valid_item(247));
        let mut seen = [false; 16];
        let mut c = TOOL_PICK;
        while c <= TOOL_SWORD {
            let mut t = 1;
            while t <= 4 {
                let id = tool_item(c, t);
                assert_eq!(tool_item_info(id), Some((c, t)));
                assert_eq!(item_max_stack(id), 1);
                assert_eq!(item_max_durability(id), TOOL_DUR[t as usize]);
                let k = (id - TOOL_ITEM_BASE) as usize;
                assert!(!seen[k]);
                seen[k] = true;
                t += 1;
            }
            c += 1;
        }
        assert_eq!(tool_item(TOOL_NONE, 1), AIR);
        assert_eq!(tool_item(TOOL_PICK, 5), AIR);
    }

    #[test]
    fn armor_durability_and_stack_limits() {
        for tier in 0..2 {
            for slot in 0..4 {
                let id = ARMOR0 + (tier * 4 + slot) as u8;
                assert!(is_armor_item(id));
                assert_eq!(armor_item_info(id), Some((tier, slot)));
                assert_eq!(item_max_stack(id), 1);
                assert_eq!(item_max_durability(id), ARMOR_DUR[tier][slot]);
            }
        }
        assert_eq!(item_max_stack(BOW), 1);
        assert_eq!(item_max_durability(BOW), 384);
        assert_eq!(item_max_stack(1), 64);
        assert_eq!(item_max_durability(1), 0);
        assert_eq!(item_max_stack(128), 0);
    }

    #[test]
    fn stack_add_split_and_clamp() {
        let mut s = ItemStack::new(1, 60);
        assert_eq!(s.count, 60);
        assert_eq!(s.add_count(10), 6);
        assert_eq!(s.count, 64);
        let half = s.split_half();
        assert_eq!(half.count, 32);
        assert_eq!(s.count, 32);
        let mut all = s.split(100);
        assert_eq!(all.count, 32);
        assert!(s.is_empty());
        assert!(all.add_count(1) == 0);
        assert_eq!(ItemStack::new(1, 200).count, 64);
        assert!(ItemStack::new(AIR, 1).is_empty());
        assert!(ItemStack::new(128, 1).is_empty());
    }

    #[test]
    fn durable_stack_damage_breaks_and_clears() {
        let mut p = ItemStack::new(tool_item(TOOL_PICK, 1), 1);
        assert_eq!(p.durability, 59);
        assert!(!p.damage(58));
        assert_eq!(p.durability, 1);
        assert!(p.damage(1));
        assert!(p.is_empty());
        let mut a = ItemStack::with_durability(ARMOR0, 1, 3);
        assert!(!a.damage(2));
        assert_eq!(a.durability, 1);
        assert!(a.damage(1));
        assert!(a.is_empty());
        let mut iron = ItemStack::new(1, 1);
        assert!(!iron.damage(5));
        assert_eq!(iron.count, 1);
    }

    #[test]
    fn save_record_round_trip_and_invalid_rejection() {
        let fresh = ItemStack::new(1, 23);
        assert_eq!(ItemStack::from_bytes(fresh.to_bytes()), fresh);
        let tool = ItemStack::with_durability(tool_item(TOOL_SWORD, 4), 1, 1234);
        assert_eq!(ItemStack::from_bytes(tool.to_bytes()), tool);
        assert!(ItemStack::from_bytes([0, 5, 0, 0]).is_empty());
        assert!(ItemStack::from_bytes([128, 5, 0, 0]).is_empty());
        assert!(ItemStack::from_bytes([tool_item(TOOL_PICK, 1), 1, 0, 0]).is_empty());
    }

    #[test]
    fn inventory_merges_fills_and_reports_leftover() {
        let mut inv = SlotInventory::new();
        assert!(inv.add_stack(ItemStack::new(1, 40)).is_empty());
        assert!(inv.add_stack(ItemStack::new(1, 30)).is_empty());
        assert_eq!(inv.slots[0].count, 64);
        assert_eq!(inv.slots[1].count, 6);
        assert!(inv.add_stack(ItemStack::new(2, 1)).is_empty());
        assert_eq!(inv.slots[2].item, 2);

        let mut full = SlotInventory::new();
        let mut i = 0;
        while i < INV_SLOTS {
            assert!(full.add_stack(ItemStack::new(1, 64)).is_empty());
            i += 1;
        }
        let left = full.add_stack(ItemStack::new(2, 5));
        assert_eq!(left.item, 2);
        assert_eq!(left.count, 5);
    }

    #[test]
    fn count_remove_selected_and_offhand_are_independent() {
        let mut inv = SlotInventory::new();
        assert!(inv.add_stack(ItemStack::new(3, 10)).is_empty());
        assert!(inv.add_stack(ItemStack::new(3, 5)).is_empty());
        assert!(inv.add_stack(ItemStack::new(4, 2)).is_empty());
        assert_eq!(inv.count_item(3), 15);
        assert_eq!(inv.remove_item(3, 12), 12);
        assert_eq!(inv.count_item(3), 3);
        assert_eq!(inv.remove_item(3, 10), 3);
        assert_eq!(inv.count_item(3), 0);

        inv.slots[0] = ItemStack::new(tool_item(TOOL_PICK, 2), 1);
        inv.set_selected(9); // wraps to 0
        assert_eq!(inv.selected_stack().item, tool_item(TOOL_PICK, 2));
        inv.offhand = ItemStack::new(22, 12);
        assert_eq!(inv.count_item(22), 0, "off-hand is not main storage");
        assert_eq!(inv.offhand.count, 12);
        inv.armor[0] = ItemStack::new(ARMOR0, 1);
        assert_eq!(inv.armor[0].durability, ARMOR_DUR[0][0]);
    }

    #[test]
    fn pickups_top_up_a_matching_offhand_stack_only() {
        let mut inv = SlotInventory::new();
        inv.offhand = ItemStack::new(5, 58);
        let left = inv.add_stack_with_offhand(ItemStack::new(5, 10));
        assert!(left.is_empty());
        assert_eq!(inv.offhand.count, 64);
        assert_eq!(inv.count_item(5), 4, "overflow goes to main storage");
        // A full offhand falls through to normal storage.
        let left = inv.add_stack_with_offhand(ItemStack::new(5, 3));
        assert!(left.is_empty());
        assert_eq!(inv.count_item(5), 7);
        // An empty offhand is not filled by pickups.
        let mut empty = SlotInventory::new();
        assert!(empty.add_stack_with_offhand(ItemStack::new(5, 8)).is_empty());
        assert!(empty.offhand.is_empty());
        assert_eq!(empty.count_item(5), 8);
    }

    #[test]
    fn migration_round_trips_through_legacy_for_single_tool_set() {
        let mut legacy = LegacyPlayer {
            counts: [0; LEGACY_KINDS],
            hotbar: [AIR; HOTBAR_SLOTS],
            selected: 1,
            tool_tiers: [2, 1, 0, 1],
            tool_dur: [120, 50, 0, 9],
            worn: [AIR; ARMOR_SLOTS],
            armor_dur: [0; ARMOR_SLOTS],
            offhand: AIR,
            item_dur: [0; 3],
        };
        legacy.counts[1] = 100;
        legacy.counts[3] = 20;
        legacy.counts[22] = 5;
        legacy.hotbar[0] = 1;
        legacy.hotbar[1] = 3;
        legacy.offhand = 22;
        legacy.worn[1] = ARMOR0 + 1;
        legacy.armor_dur[1] = 180;
        let (inv, rem) = migrate_legacy(&legacy);
        assert_eq!(rem, [0u16; LEGACY_KINDS]);
        let back = downgrade_to_legacy(&inv);
        assert_eq!(back.selected, legacy.selected);
        assert_eq!(back.hotbar, legacy.hotbar);
        assert_eq!(back.offhand, legacy.offhand);
        assert_eq!(back.counts[1], 100);
        assert_eq!(back.counts[3], 20);
        assert_eq!(back.counts[22], 5);
        assert_eq!(back.tool_tiers, legacy.tool_tiers);
        assert_eq!(back.tool_dur, legacy.tool_dur);
        assert_eq!(back.worn, legacy.worn);
        assert_eq!(back.armor_dur, legacy.armor_dur);
        let chest = migrate_legacy_chest(&{ let mut c = [0u16; LEGACY_KINDS]; c[16]=70; c[3]=5; c }).0;
        let cc = downgrade_chest_slots(&chest);
        assert_eq!(cc[16], 70);
        assert_eq!(cc[3], 5);
    }

    #[test]
    fn generic_slot_helpers_work_for_chests() {
        let mut chest = [ItemStack::EMPTY; CHEST_SLOTS];
        assert!(add_stack_to_slots(&mut chest, ItemStack::new(16, 64)).is_empty());
        assert!(add_stack_to_slots(&mut chest, ItemStack::new(16, 6)).is_empty());
        assert_eq!(chest[0].count, 64);
        assert_eq!(chest[1].count, 6);
        assert_eq!(count_item_in_slots(&chest, 16), 70);
        assert_eq!(remove_item_from_slots(&mut chest, 16, 10), 10);
        assert_eq!(count_item_in_slots(&chest, 16), 60);
    }

    #[test]
    fn legacy_chest_migration_splits_stacks_and_reports_overflow() {
        let mut counts = [0u16; LEGACY_KINDS];
        counts[16] = 70; // planks: 64 + 6
        counts[3] = 5; // stone
        counts[1] = 30;
        let (slots, rem) = migrate_legacy_chest(&counts);
        assert_eq!(slots[0].item, 1);
        assert_eq!(slots[0].count, 30);
        assert_eq!(slots[1].item, 3);
        assert_eq!(slots[1].count, 5);
        assert_eq!(slots[2].item, 16);
        assert_eq!(slots[2].count, 64);
        assert_eq!(slots[3].item, 16);
        assert_eq!(slots[3].count, 6);
        assert_eq!(rem, [0u16; LEGACY_KINDS]);

        // More than 27 full stacks cannot fit; leftovers stay in rem.
        let mut huge = [0u16; LEGACY_KINDS];
        huge[16] = 70 * 64;
        let (full, left) = migrate_legacy_chest(&huge);
        assert_eq!(full.len(), CHEST_SLOTS);
        assert_eq!(left[16], (70 - CHEST_SLOTS as u16) * 64);
    }

    #[test]
    fn v25_player_and_chest_slot_codecs_round_trip() {
        let mut inv = SlotInventory::new();
        inv.selected = 4;
        inv.slots[0] = ItemStack::new(1, 37);
        inv.slots[35] = ItemStack::new(tool_item(TOOL_SWORD, 3), 1);
        inv.armor[2] = ItemStack::with_durability(ARMOR0 + 6, 1, 321);
        inv.offhand = ItemStack::new(22, 12);
        let mut buf = [0xAA; PLAYER_SLOTS_BYTES + 4];
        assert!(write_player_slots(&inv, &mut buf));
        assert_eq!(buf[PLAYER_SLOTS_BYTES..], [0xAA; 4]);
        let got = read_player_slots(&buf, inv.selected).unwrap();
        assert_eq!(got.selected, 4);
        assert_eq!(got.slots[0], inv.slots[0]);
        assert_eq!(got.slots[35], inv.slots[35]);
        assert_eq!(got.armor[2], inv.armor[2]);
        assert_eq!(got.offhand, inv.offhand);
        assert!(read_player_slots(&buf[..PLAYER_SLOTS_BYTES - 1], 0).is_none());

        let mut chest = [ItemStack::EMPTY; CHEST_SLOTS];
        chest[0] = ItemStack::new(16, 64);
        chest[26] = ItemStack::new(tool_item(TOOL_PICK, 1), 1);
        let mut cbuf = [0u8; CHEST_SLOTS_BYTES];
        assert!(write_chest_slots(&chest, &mut cbuf));
        assert_eq!(read_chest_slots(&cbuf), Some(chest));
        assert!(read_chest_slots(&cbuf[..CHEST_SLOTS_BYTES - 1]).is_none());
    }

    #[test]
    fn chest_slots_keep_double_stacks_while_player_slots_cap_at_64() {
        let big = ItemStack {
            item: 16,
            count: CHEST_STACK,
            durability: 0,
        };
        assert_eq!(ItemStack::from_chest_bytes(big.to_bytes()), big);
        assert_eq!(ItemStack::from_bytes(big.to_bytes()).count, MAX_STACK);
        let mut chest = [ItemStack::EMPTY; CHEST_SLOTS];
        chest[0] = big;
        let mut buf = [0u8; CHEST_SLOTS_BYTES];
        assert!(write_chest_slots(&chest, &mut buf));
        assert_eq!(read_chest_slots(&buf).unwrap()[0].count, CHEST_STACK);
        assert_eq!(
            ItemStack::from_chest_bytes([16, 255, 0, 0]).count,
            CHEST_STACK
        );
    }

    #[test]
    fn chest_quick_move_tops_up_double_stacks() {
        let mut chest = [ItemStack::EMPTY; CHEST_SLOTS];
        chest[0] = ItemStack::new(16, 63);
        assert!(add_stack_to_chest_slots(&mut chest, ItemStack::new(16, 64)).is_empty());
        assert_eq!(chest[0].count, CHEST_STACK);
        assert!(chest[1].is_empty());

        // Full chest slot: the remainder spills to the next free slot or stays
        // in the source stack when every chest slot is full.
        chest[0] = ItemStack { item: 16, count: 100, durability: 0 };
        let left = add_stack_to_chest_slots(&mut chest[..1], ItemStack::new(16, 64));
        assert_eq!(chest[0].count, CHEST_STACK);
        assert_eq!(left.count, 37);

        // A 64-item chest stack accepts another 63 to reach 127.
        chest[0] = ItemStack::new(16, 64);
        let left = add_stack_to_chest_slots(&mut chest[..1], ItemStack::new(16, 64));
        assert_eq!(chest[0].count, CHEST_STACK);
        assert_eq!(left.count, 1);
    }

    #[test]
    fn legacy_migration_preserves_hotbar_offhand_tools_armor_and_spill() {
        let mut legacy = LegacyPlayer {
            counts: [0; LEGACY_KINDS],
            hotbar: [AIR; HOTBAR_SLOTS],
            selected: 1,
            tool_tiers: [0; 4],
            tool_dur: [0; 4],
            worn: [AIR; ARMOR_SLOTS],
            armor_dur: [0; ARMOR_SLOTS],
            offhand: AIR,
            item_dur: [0; 3],
        };
        legacy.counts[1] = 100; // dirt: 64 on the hotbar + 36 spill
        legacy.counts[3] = 20; // stone on hotbar
        legacy.counts[22] = 5; // torches in off-hand
        legacy.hotbar[0] = 1;
        legacy.hotbar[1] = 3;
        legacy.offhand = 22;
        legacy.tool_tiers = [2, 1, 0, 1];
        legacy.tool_dur = [131, 55, 0, 10];
        legacy.worn[1] = ARMOR0 + 1; // iron chestplate
        legacy.armor_dur[1] = 200;
        let (inv, rem) = migrate_legacy(&legacy);
        assert_eq!(inv.selected, 1);
        assert_eq!(inv.slots[0].item, 1);
        assert_eq!(inv.slots[0].count, 64);
        assert_eq!(inv.slots[1].item, 3);
        assert_eq!(inv.slots[1].count, 20);
        assert_eq!(inv.offhand.item, 22);
        assert_eq!(inv.offhand.count, 5);
        assert_eq!(inv.slots[HOTBAR_SLOTS].item, 1);
        assert_eq!(inv.slots[HOTBAR_SLOTS].count, 36);
        assert_eq!(rem[1], 0);
        assert_eq!(rem[22], 0);
        // Tools become real items with preserved durability.
        let pick = tool_item(TOOL_PICK, 2);
        let axe = tool_item(TOOL_AXE, 1);
        let sword = tool_item(TOOL_SWORD, 1);
        assert_eq!(inv.count_item(pick), 1);
        let mut found_pick = false;
        let mut found_axe = false;
        let mut found_sword = false;
        let mut i = 0;
        while i < INV_SLOTS {
            let s = inv.slots[i];
            if s.item == pick {
                assert_eq!(s.durability, 131);
                found_pick = true;
            }
            if s.item == axe {
                assert_eq!(s.durability, 55);
                found_axe = true;
            }
            if s.item == sword {
                assert_eq!(s.durability, 10);
                found_sword = true;
            }
            i += 1;
        }
        assert!(found_pick && found_axe && found_sword);
        assert_eq!(inv.armor[1].item, ARMOR0 + 1);
        assert_eq!(inv.armor[1].durability, 200);
    }

    #[test]
    fn armor_slots_take_only_their_own_piece() {
        let mut slot = 0;
        while slot < ARMOR_SLOTS {
            let mut item = 0u8;
            while item < 255 {
                let own = item == ARMOR0 + slot as u8 || item == ARMOR0 + 4 + slot as u8;
                assert_eq!(armor_slot_takes(slot, item), own, "slot {slot} item {item}");
                item += 1;
            }
            slot += 1;
        }
    }
}
