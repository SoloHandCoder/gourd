//! Login: who is connecting, and connection encryption.
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: String,
    pub uuid: Uuid,
    /// (name, value, signature), e.g. the skin.
    pub properties: Vec<(String, String, Option<String>)>,
}

/// The id vanilla gives players when online mode is off.
pub fn offline_profile(name: &str) -> Profile {
    // Java's UUID.nameUUIDFromBytes: plain MD5 with version 3 bits, no namespace
    Profile {
        name: name.into(),
        uuid: uuid::Builder::from_md5_bytes(md5(format!("OfflinePlayer:{name}").as_bytes())).into_uuid(),
        properties: vec![],
    }
}

pub fn valid_name(name: &str) -> bool {
    (1..=16).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn md5(data: &[u8]) -> [u8; 16] {
    use md5::{Digest, Md5};
    Md5::digest(data).into()
}

#[cfg(test)]
mod tests {
    #[test]
    fn offline_uuid_matches_java() {
        assert_eq!(super::offline_profile("Notch").uuid.to_string(), "b50ad385-829d-3141-a216-7e7d7539ba7f");
    }
}
