//! Passwords, tokens and digests for `luajoon.auth`. This takes the place of
//! `runtime/luajoon/auth_native.lua`, which does the same with C libraries where the program
//! runs without this server.

use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{Error, PasswordHasher, PasswordVerifier};
use argon2::{Algorithm, Argon2, Params, Version};
use mlua::{Lua, LuaString, Table};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// What OWASP recommends first: 19 MB, twice. auth_native.lua has the same numbers. A hash holds
/// those it was made with, so these can grow later.
const MEMORY: u32 = 19 * 1024;
const PASSES: u32 = 2;
const LANES: u32 = 1;

fn wrong(problem: impl std::fmt::Display) -> mlua::Error {
    mlua::Error::runtime(format!("can't work out a password's hash: {problem}"))
}

/// The usual text for a hash, such as `$argon2id$v=19$m=19456,t=2,p=1$...`, with a new salt.
fn hash(password: &[u8]) -> mlua::Result<String> {
    let params = Params::new(MEMORY, PASSES, LANES, None).map_err(wrong)?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    Ok(argon2.hash_password(password).map_err(wrong)?.to_string())
}

fn verify(password: &[u8], hash: &str) -> mlua::Result<bool> {
    let hash = PasswordHash::new(hash).map_err(wrong)?;
    // The numbers come from the hash.
    match Argon2::default().verify_password(password, &hash) {
        Ok(()) => Ok(true),
        Err(Error::PasswordInvalid) => Ok(false),
        Err(e) => Err(wrong(e)),
    }
}

fn scrypt(password: &[u8], salt: &[u8], n: u64, r: u32, p: u32) -> mlua::Result<[u8; 32]> {
    if !n.is_power_of_two() {
        return Err(wrong("bad numbers for scrypt"));
    }
    let params = scrypt::Params::new(n.ilog2() as u8, r, p).map_err(wrong)?;
    let mut out = [0; 32];
    scrypt::scrypt(password, salt, &params, &mut out).map_err(wrong)?;
    Ok(out)
}

/// The module `luajoon.auth_native`.
pub fn module(lua: &Lua) -> mlua::Result<Table> {
    let module = lua.create_table()?;
    let random = |lua: &Lua, size: usize| {
        let mut out = vec![0; size];
        getrandom::fill(&mut out).map_err(|e| mlua::Error::runtime(format!("no random numbers: {e}")))?;
        lua.create_string(out)
    };
    module.set("random", lua.create_function(random)?)?;
    let sha256 = |lua: &Lua, text: LuaString| lua.create_string(Sha256::digest(text.as_bytes()));
    module.set("sha256", lua.create_function(sha256)?)?;
    module.set("hash", lua.create_function(|_, password: LuaString| hash(&password.as_bytes()))?)?;
    let check = |_: &Lua, (password, hash): (LuaString, String)| verify(&password.as_bytes(), &hash);
    module.set("verify", lua.create_function(check)?)?;
    let old = |lua: &Lua, (password, salt, n, r, p): (LuaString, LuaString, u64, u32, u32)| {
        lua.create_string(scrypt(&password.as_bytes(), &salt.as_bytes(), n, r, p)?)
    };
    module.set("scrypt", lua.create_function(old)?)?;
    let equal = |_: &Lua, (a, b): (LuaString, LuaString)| Ok(bool::from(a.as_bytes().ct_eq(&b.as_bytes())));
    module.set("equal", lua.create_function(equal)?)?;
    Ok(module)
}
