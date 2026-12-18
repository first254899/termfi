pub fn flac(fields: &[&str]) -> Vec<u8> {
    let bare = include_bytes!("flac-bare.bin");
    let mut bytes = bare[..56].to_vec();
    bytes.extend((fields.len() as u32).to_le_bytes());
    for field in fields {
        bytes.extend((field.len() as u32).to_le_bytes());
        bytes.extend(field.as_bytes());
    }
    let length = (bytes.len() - 46) as u32;
    bytes[43..46].copy_from_slice(&length.to_be_bytes()[1..]);
    bytes.extend(&bare[60..]);
    bytes
}
