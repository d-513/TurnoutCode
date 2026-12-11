//! Deterministic port blocks (blueprint §8): workspace `slot_id` (1, 2, ...) maps to a
//! 100-port block starting at `10000 + slot_id * 100`.

pub const PORT_BASE: u16 = 10000;
pub const PORTS_PER_SLOT: u16 = 100;
/// Highest slot whose block still fits under 65535.
pub const MAX_SLOT: u16 = (u16::MAX - PORT_BASE) / PORTS_PER_SLOT - 1;

/// First port of the slot's block (`TURNOUT_PORT_OFFSET`). `None` if out of range / slot 0.
pub fn port_offset(slot_id: u16) -> Option<u16> {
    (1..=MAX_SLOT)
        .contains(&slot_id)
        .then(|| PORT_BASE + slot_id * PORTS_PER_SLOT)
}

/// Env vars injected into every harness / PTY / setup_cmd process of a workspace.
/// `PORT = offset`, `API_PORT = offset + 1`, `DB_PORT = offset + 2`.
pub fn port_env(slot_id: u16) -> Option<[(&'static str, String); 4]> {
    let o = port_offset(slot_id)?;
    Some([
        ("PORT", o.to_string()),
        ("API_PORT", (o + 1).to_string()),
        ("DB_PORT", (o + 2).to_string()),
        ("TURNOUT_PORT_OFFSET", o.to_string()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots() {
        assert_eq!(port_offset(0), None);
        assert_eq!(port_offset(1), Some(10100));
        assert_eq!(port_offset(2), Some(10200));
        assert!(u32::from(port_offset(MAX_SLOT).unwrap()) + u32::from(PORTS_PER_SLOT) - 1 <= 65535);
        assert_eq!(port_offset(MAX_SLOT + 1), None);
        assert_eq!(port_env(1).unwrap()[1], ("API_PORT", "10101".to_string()));
    }
}
