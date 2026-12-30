//! Argon2 password hashing, off the network threads and limited in parallel
//! so that a login flood cannot use up all memory.

use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use md5::{Digest, Md5};
use tokio::sync::Semaphore;

static RUNNING: Semaphore = Semaphore::const_new(4);

/// rAthena can keep passwords as MD5, and then nobody knows them any more.
/// Such an account gets the Argon2 hash of that MD5 behind this mark, and a
/// normal one when its owner logs in. The MD5 itself opens nothing.
const OVER_MD5: &str = "md5:";

pub fn hash(password: &[u8]) -> anyhow::Result<String> {
    let hash = Argon2::default().hash_password(password).map_err(|e| anyhow::anyhow!("hashing: {e}"))?;
    Ok(hash.to_string())
}

/// For a password of which only the MD5 is known, as 32 hexadecimal digits.
pub fn hash_md5(md5: &str) -> anyhow::Result<String> {
    Ok(format!("{OVER_MD5}{}", hash(md5.to_ascii_lowercase().as_bytes())?))
}

/// Whether the hash should be replaced now that the password is known.
pub fn is_outdated(hash: &str) -> bool {
    hash.starts_with(OVER_MD5)
}

fn md5_of(password: &[u8]) -> String {
    Md5::digest(password).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// With no hash (unknown account) this takes just as long and returns false,
/// so response time does not reveal which accounts exist.
pub async fn verify(password: Vec<u8>, hash: Option<String>) -> anyhow::Result<bool> {
    let _permit = RUNNING.acquire().await?;
    let verified = tokio::task::spawn_blocking(move || {
        let (password, hash) = match hash {
            Some(hash) => match hash.strip_prefix(OVER_MD5) {
                Some(hash) => (md5_of(&password).into_bytes(), hash.to_owned()),
                None => (password, hash),
            },
            None => (password, String::new()),
        };
        let Ok(hash) = PasswordHash::new(&hash) else {
            let _ = self::hash(&password);
            return false;
        };
        Argon2::default().verify_password(&password, &hash).is_ok()
    });
    Ok(verified.await?)
}

/// Like `hash`, for the network threads.
pub async fn hash_later(password: Vec<u8>) -> anyhow::Result<String> {
    let _permit = RUNNING.acquire().await?;
    tokio::task::spawn_blocking(move || hash(&password)).await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn passwords_known_only_as_md5() {
        const MD5: &str = "5ebe2294ecd0e0f08eab7690d2a6ee69";
        let hash = hash_md5(MD5).unwrap();
        assert!(is_outdated(&hash) && !hash.contains(MD5));
        let opens = async |password: &str, hash: &str| verify(password.into(), Some(hash.into())).await.unwrap();
        assert!(opens("secret", &hash).await);
        assert!(!opens("Secret", &hash).await);
        assert!(!opens(MD5, &hash).await, "a stolen MD5 must not be enough");
        assert!(!opens("", "").await);
        let normal = hash_later(b"secret".into()).await.unwrap();
        assert!(!is_outdated(&normal) && opens("secret", &normal).await);
    }
}
