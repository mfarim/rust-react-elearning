//! Temporary passwords for accounts created by an admin or imported from Excel.
//!
//! Every account gets its own random password, shown once to the admin who created it. There is no
//! shared default password: the source code is public, so a shared default would let anyone who
//! knows a student's e-mail sign in before the student does.

/// Letters and digits that are hard to confuse when read from paper (no 0/O, 1/l/I).
const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
const GROUPS: usize = 3;
const GROUP_LEN: usize = 4;

/// A random password such as `Kx7m-Pq4t-Wz9r`: 12 characters from a 57-symbol alphabet
/// (about 70 bits of entropy), in groups of four so it can be copied from a printed slip.
///
/// Randomness comes from the operating system's CSPRNG (through `uuid`'s v4 generator).
/// Rejection sampling keeps every symbol equally likely.
pub fn generate_temporary_password() -> String {
    let needed = GROUPS * GROUP_LEN;
    let limit = (256 / ALPHABET.len() * ALPHABET.len()) as u8; // 228: largest multiple of 57 below 256
    let mut symbols = Vec::with_capacity(needed);
    while symbols.len() < needed {
        for byte in uuid::Uuid::new_v4().into_bytes() {
            if byte < limit && symbols.len() < needed {
                symbols.push(ALPHABET[(byte as usize) % ALPHABET.len()] as char);
            }
        }
    }
    symbols
        .chunks(GROUP_LEN)
        .map(|chunk| chunk.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn temporary_passwords_are_grouped_and_use_the_alphabet() {
        let password = generate_temporary_password();
        assert_eq!(password.len(), 14);
        let groups: Vec<&str> = password.split('-').collect();
        assert_eq!(groups.len(), 3);
        for group in groups {
            assert_eq!(group.len(), 4);
            assert!(group.bytes().all(|b| ALPHABET.contains(&b)), "{password}");
        }
    }

    #[test]
    fn temporary_passwords_do_not_repeat() {
        let passwords: HashSet<String> =
            (0..2_000).map(|_| generate_temporary_password()).collect();
        assert_eq!(passwords.len(), 2_000);
    }

    #[test]
    fn every_symbol_can_appear() {
        let seen: HashSet<char> = (0..2_000)
            .flat_map(|_| generate_temporary_password().chars().collect::<Vec<_>>())
            .filter(|c| *c != '-')
            .collect();
        assert_eq!(seen.len(), ALPHABET.len());
    }
}
