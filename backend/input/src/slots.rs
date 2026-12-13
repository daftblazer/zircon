//! Which player a pad is: slots are stable. A pad that is unplugged and plugged back in gets its
//! old slot (while nobody else took it); a new pad takes the lowest free one.

/// Who sits where. `K` identifies a physical pad across replugs.
pub struct Slots<K> {
    /// Per slot: the last pad that held it, and whether that pad is plugged in now.
    seats: Vec<Seat<K>>,
}

struct Seat<K> {
    owner: K,
    present: bool,
}

impl<K: PartialEq + Clone> Slots<K> {
    pub fn new() -> Self {
        Slots { seats: Vec::new() }
    }

    /// The slot for a pad that was just plugged in.
    pub fn plug(&mut self, key: &K) -> usize {
        // Its old seat, if still free.
        if let Some(i) = self
            .seats
            .iter()
            .position(|s| !s.present && s.owner == *key)
        {
            self.seats[i].present = true;
            return i;
        }
        // Otherwise the lowest free seat (its old owner loses the claim on it).
        if let Some(i) = self.seats.iter().position(|s| !s.present) {
            self.seats[i] = Seat {
                owner: key.clone(),
                present: true,
            };
            return i;
        }
        self.seats.push(Seat {
            owner: key.clone(),
            present: true,
        });
        self.seats.len() - 1
    }

    /// Two players trade seats (their pads' claims go with them).
    pub fn swap(&mut self, a: usize, b: usize) {
        if a < self.seats.len() && b < self.seats.len() {
            self.seats.swap(a, b);
        }
    }

    pub fn unplug(&mut self, slot: usize) {
        if let Some(s) = self.seats.get_mut(slot) {
            s.present = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pad_keeps_its_slot_and_newcomers_take_the_lowest_free() {
        let mut s = Slots::new();
        assert_eq!(s.plug(&"a"), 0);
        assert_eq!(s.plug(&"b"), 1);
        s.unplug(0);
        s.unplug(1);
        // b comes back first and still gets slot 1.
        assert_eq!(s.plug(&"b"), 1);
        assert_eq!(s.plug(&"a"), 0);
        s.unplug(0);
        // A stranger takes the free slot 0; a, coming back, finds it taken and goes to a new one.
        assert_eq!(s.plug(&"c"), 0);
        assert_eq!(s.plug(&"a"), 2);
    }
}
