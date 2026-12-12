use md5::Md5;
use sha1::Digest;

pub fn offline_uuid(username: &str) -> String {
    let mut h = Md5::new();
    h.update(format!("OfflinePlayer:{username}").as_bytes());
    let d = h.finalize();
    let hex: String = d.iter().map(|b| format!("{:02x}", b)).collect();
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

pub fn offline(name: &str) -> (String, String) {
    let name = name.trim();
    let name = if name.is_empty() { "Player" } else { name };
    (offline_uuid(name), name.to_string())
}
