//! Files with changes to a database, as sqlx names and counts them:
//! `<version>_<what it does>.sql`, or a pair of `.up.sql` and `.down.sql`.

use std::path::Path;

/// Lua has whole numbers up to this one.
const MAX_VERSION: i64 = 1 << 53;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Way {
    /// Without a way back.
    Only,
    Up,
    Down,
}

impl Way {
    pub fn suffix(self) -> &'static str {
        match self {
            Way::Only => ".sql",
            Way::Up => ".up.sql",
            Way::Down => ".down.sql",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Migration {
    pub version: i64,
    pub description: String,
    pub way: Way,
    /// Where it is, for messages.
    pub path: String,
    pub sql: String,
}

impl Migration {
    /// Whether it runs outside of a transaction, as `CREATE INDEX CONCURRENTLY` must.
    pub fn alone(&self) -> bool {
        self.sql.starts_with("-- no-transaction")
    }
}

/// The version, description and way in a file's name. `None` for other files, which sqlx
/// ignores too.
pub fn read_name(name: &str) -> Result<Option<(i64, String, Way)>, String> {
    let Some((version, rest)) = name.split_once('_') else { return Ok(None) };
    if !rest.ends_with(".sql") {
        return Ok(None);
    }
    let version = match version.parse::<i64>() {
        Ok(n) if (0..=MAX_VERSION).contains(&n) => n,
        _ => return Err(format!("`{name}` must start with a number, as in `1_users.sql`")),
    };
    let way = [Way::Up, Way::Down].into_iter().find(|w| rest.ends_with(w.suffix())).unwrap_or(Way::Only);
    let description = rest.strip_suffix(way.suffix()).unwrap_or(rest).replace('_', " ");
    Ok(Some((version, description, way)))
}

/// Put them in order, and give what is wrong with them, with the path of the file.
pub fn sort(all: &mut [Migration]) -> Result<(), (String, String)> {
    all.sort_by_key(|m| (m.version, m.way));
    for pair in all.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if a.version == b.version && (a.way, b.way) != (Way::Up, Way::Down) {
            return Err((b.path.clone(), format!("`{}` has the same number, {}", a.path, a.version)));
        }
    }
    let up = |v: i64| all.iter().any(|m| m.version == v && m.way != Way::Down);
    if let Some(m) = all.iter().find(|m| m.way == Way::Down && !up(m.version)) {
        return Err((m.path.clone(), "there is no `.up.sql` that this undoes".into()));
    }
    Ok(())
}

/// Read the migrations of a directory, in order. A problem comes with the path of the file.
pub fn load(dir: &Path, read: &dyn Fn(&Path) -> Option<String>) -> Result<Vec<Migration>, (String, String)> {
    let whole = |e: std::io::Error| (dir.display().to_string(), e.to_string());
    let mut all = Vec::new();
    for file in std::fs::read_dir(dir).map_err(whole)? {
        let file = file.map_err(whole)?;
        let path = file.path().display().to_string();
        let found = read_name(&file.file_name().to_string_lossy()).map_err(|msg| (path.clone(), msg))?;
        let Some((version, description, way)) = found.filter(|_| file.path().is_file()) else { continue };
        let sql = read(&file.path()).ok_or((path.clone(), "this can't be read".to_string()))?;
        all.push(Migration { version, description, way, path, sql });
    }
    sort(&mut all)?;
    Ok(all)
}

/// What a new file's name starts with, as sqlx chooses it: one more than the last number if
/// the files are counted, or else the time in UTC.
pub fn next_version(all: &[Migration], counted: Option<bool>, now: u64) -> String {
    let ups: Vec<&Migration> = all.iter().filter(|m| m.way != Way::Down).collect();
    let counts = counted.unwrap_or(match ups.as_slice() {
        [.., a, b] => b.version - a.version == 1,
        [one] => one.version <= 1,
        [] => false,
    });
    if counts {
        return format!("{:04}", ups.last().map_or(1, |m| m.version + 1));
    }
    let (days, seconds) = (now / 86400, now % 86400);
    // From days since 1970 to a date, by counting years that start in March.
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted % 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let part = (5 * day_of_year + 2) / 153;
    let (day, month) = (day_of_year - (153 * part + 2) / 5 + 1, if part < 10 { part + 3 } else { part - 9 });
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}{:02}{:02}{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
}

// Checksums ---------------------------------------------------------------------------

/// The first bits of the cube roots of the first 80 primes.
const ROUNDS: [u64; 80] = [
    0x428a2f98d728ae22,
    0x7137449123ef65cd,
    0xb5c0fbcfec4d3b2f,
    0xe9b5dba58189dbbc,
    0x3956c25bf348b538,
    0x59f111f1b605d019,
    0x923f82a4af194f9b,
    0xab1c5ed5da6d8118,
    0xd807aa98a3030242,
    0x12835b0145706fbe,
    0x243185be4ee4b28c,
    0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f,
    0x80deb1fe3b1696b1,
    0x9bdc06a725c71235,
    0xc19bf174cf692694,
    0xe49b69c19ef14ad2,
    0xefbe4786384f25e3,
    0x0fc19dc68b8cd5b5,
    0x240ca1cc77ac9c65,
    0x2de92c6f592b0275,
    0x4a7484aa6ea6e483,
    0x5cb0a9dcbd41fbd4,
    0x76f988da831153b5,
    0x983e5152ee66dfab,
    0xa831c66d2db43210,
    0xb00327c898fb213f,
    0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2,
    0xd5a79147930aa725,
    0x06ca6351e003826f,
    0x142929670a0e6e70,
    0x27b70a8546d22ffc,
    0x2e1b21385c26c926,
    0x4d2c6dfc5ac42aed,
    0x53380d139d95b3df,
    0x650a73548baf63de,
    0x766a0abb3c77b2a8,
    0x81c2c92e47edaee6,
    0x92722c851482353b,
    0xa2bfe8a14cf10364,
    0xa81a664bbc423001,
    0xc24b8b70d0f89791,
    0xc76c51a30654be30,
    0xd192e819d6ef5218,
    0xd69906245565a910,
    0xf40e35855771202a,
    0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8,
    0x1e376c085141ab53,
    0x2748774cdf8eeb99,
    0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63,
    0x4ed8aa4ae3418acb,
    0x5b9cca4f7763e373,
    0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc,
    0x78a5636f43172f60,
    0x84c87814a1f0ab72,
    0x8cc702081a6439ec,
    0x90befffa23631e28,
    0xa4506cebde82bde9,
    0xbef9a3f7b2c67915,
    0xc67178f2e372532b,
    0xca273eceea26619c,
    0xd186b8c721c0c207,
    0xeada7dd6cde0eb1e,
    0xf57d4f7fee6ed178,
    0x06f067aa72176fba,
    0x0a637dc5a2c898a6,
    0x113f9804bef90dae,
    0x1b710b35131c471b,
    0x28db77f523047d84,
    0x32caab7b40c72493,
    0x3c9ebe0a15c9bebc,
    0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6,
    0x597f299cfc657e2a,
    0x5fcb6fab3ad6faec,
    0x6c44198c4a475817,
];

/// SHA-384 of a file, as letters and digits. sqlx keeps the same with each migration.
pub fn checksum(text: &str) -> String {
    let mut state: [u64; 8] = [
        0xcbbb9d5dc1059ed8,
        0x629a292a367cd507,
        0x9159015a3070dd17,
        0x152fecd8f70e5939,
        0x67332667ffc00b31,
        0x8eb44a8768581511,
        0xdb0c2e0d64f98fa7,
        0x47b5481dbefa4fa4,
    ];
    let mut bytes = text.as_bytes().to_vec();
    let bits = bytes.len() as u128 * 8;
    bytes.push(0x80);
    while bytes.len() % 128 != 112 {
        bytes.push(0);
    }
    bytes.extend(bits.to_be_bytes());
    for block in bytes.as_chunks::<128>().0 {
        let mut w = [0u64; 80];
        for (word, part) in w.iter_mut().zip(block.as_chunks::<8>().0) {
            *word = u64::from_be_bytes(*part);
        }
        for i in 16..80 {
            let (a, b) = (w[i - 15], w[i - 2]);
            let s0 = a.rotate_right(1) ^ a.rotate_right(8) ^ (a >> 7);
            let s1 = b.rotate_right(19) ^ b.rotate_right(61) ^ (b >> 6);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for (k, w) in ROUNDS.iter().zip(w) {
            let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
            let choice = (e & f) ^ (!e & g);
            let one = h.wrapping_add(s1).wrapping_add(choice).wrapping_add(*k).wrapping_add(w);
            let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
            let two = s0.wrapping_add((a & b) ^ (a & c) ^ (b & c));
            (h, g, f, e, d, c, b, a) = (g, f, e, d.wrapping_add(one), c, b, a, one.wrapping_add(two));
        }
        for (s, v) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *s = s.wrapping_add(v);
        }
    }
    state[..6].iter().map(|s| format!("{s:016x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(name: &str) -> Migration {
        let (version, description, way) = read_name(name).expect("a good name").expect("a migration");
        Migration { version, description, way, path: name.into(), sql: String::new() }
    }

    #[test]
    fn reads_names() {
        let read = |n: &str| read_name(n).map(|m| m.map(|(v, d, w)| format!("{v} {d}{}", w.suffix())));
        assert_eq!(read("0001_add_users.sql"), Ok(Some("1 add users.sql".into())));
        assert_eq!(read("20261225081752_likes.down.sql"), Ok(Some("20261225081752 likes.down.sql".into())));
        assert_eq!(read("README.md"), Ok(None));
        assert_eq!(read("seed.sql"), Ok(None));
        assert!(read("first_users.sql").is_err());
        assert!(read("-1_users.sql").is_err());
    }

    #[test]
    fn finds_what_is_wrong_with_files() {
        let wrong = |names: &[&str]| {
            let mut all: Vec<Migration> = names.iter().map(|n| named(n)).collect();
            sort(&mut all).err().map(|(_, msg)| msg)
        };
        assert_eq!(wrong(&["2_b.down.sql", "2_b.up.sql", "1_a.sql"]), None);
        assert_eq!(wrong(&["1_a.sql", "01_b.sql"]), Some("`1_a.sql` has the same number, 1".into()));
        assert_eq!(wrong(&["1_a.sql", "1_a.down.sql"]), Some("`1_a.sql` has the same number, 1".into()));
        assert_eq!(wrong(&["1_a.down.sql"]), Some("there is no `.up.sql` that this undoes".into()));
    }

    #[test]
    fn numbers_new_files_like_sqlx() {
        let next = |names: &[&str], counted| {
            next_version(&names.iter().map(|n| named(n)).collect::<Vec<_>>(), counted, 1_798_186_672)
        };
        assert_eq!(next(&[], None), "20261225081752");
        assert_eq!(next(&[], Some(true)), "0001");
        assert_eq!(next(&["1_a.sql"], None), "0002");
        assert_eq!(next(&["8_a.sql", "9_a.sql"], None), "0010");
        assert_eq!(next(&["7_a.sql", "9_a.sql"], None), "20261225081752");
        assert_eq!(next(&["1_a.sql"], Some(false)), "20261225081752");
    }

    #[test]
    fn makes_checksums() {
        let abc = "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7";
        assert_eq!(checksum("abc"), abc);
        let long = "SELECT 1;\n".repeat(30);
        assert_eq!(
            checksum(&long),
            "70924beb6ee71f8a2114361c8dabd80676164ea9ac01c5e3ae11addd374bb4237451a198fac97640c0cc65af79c5fc2a"
        );
    }
}
