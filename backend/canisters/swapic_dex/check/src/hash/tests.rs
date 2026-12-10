use super::*;

const TEXT: &str = "00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff";

fn sample() -> Hash256 {
    let mut bytes = [0u8; 32];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = if index % 2 == 0 { 0x00 } else { 0xff };
    }
    Hash256(bytes)
}

#[test]
fn reads_and_writes_64_hex_digits() {
    assert_eq!(TEXT.parse::<Hash256>(), Ok(sample()));
    assert_eq!(sample().to_string(), TEXT);
}

#[test]
fn reads_a_leading_0x_and_upper_case() {
    let text = format!("0x{}", TEXT.to_uppercase());
    assert_eq!(text.parse::<Hash256>(), Ok(sample()));
}

#[test]
fn refuses_text_that_is_not_hex() {
    assert_eq!(
        "xyz".parse::<Hash256>(),
        Err(HashError::NotHex {
            text: "xyz".to_owned()
        })
    );
    assert_eq!(
        HashError::NotHex {
            text: "xyz".to_owned()
        }
        .to_string(),
        "\"xyz\" is not a hex hash"
    );
}

#[test]
fn refuses_a_hash_of_another_length() {
    assert_eq!("00ff".parse::<Hash256>(), Err(HashError::Length { len: 2 }));
    assert_eq!(
        Hash256::from_slice(&[0; 33]),
        Err(HashError::Length { len: 33 })
    );
    assert_eq!(
        HashError::Length { len: 2 }.to_string(),
        "a hash has 32 bytes, not 2"
    );
}

#[test]
fn serializes_as_hex_text() {
    assert_eq!(
        serde_json::to_string(&sample()).unwrap(),
        format!("\"{TEXT}\"")
    );
}
