use fenpos_agent::encoding::codepage::{can_encode, encode};
use fenpos_agent::enums::Codepage;

#[test]
fn euro_sign_is_0xd5_on_cp858() {
    assert_eq!(encode(Codepage::Cp858, "€"), vec![0xD5]);
}

#[test]
fn a_umlaut_is_0x8e_on_cp437() {
    assert_eq!(encode(Codepage::Cp437, "Ä"), vec![0x8E]);
}

#[test]
fn an_astral_character_is_one_question_mark() {
    assert_eq!(encode(Codepage::Cp1252, "😀"), vec![b'?']);
}

#[test]
fn an_unmappable_bmp_character_is_one_question_mark() {
    assert_eq!(encode(Codepage::Cp437, "€"), vec![b'?']);
}

#[test]
fn ascii_comes_from_the_table() {
    assert_eq!(encode(Codepage::Cp437, "Az 09~"), b"Az 09~".to_vec());
}

#[test]
fn zhe_is_encodable_on_cp866() {
    assert!(can_encode(Codepage::Cp866, 'Ж'));
}

#[test]
fn astral_characters_are_never_encodable() {
    assert!(!can_encode(Codepage::Cp1252, '😀'));
}

#[test]
fn euro_is_not_encodable_on_cp437() {
    assert!(!can_encode(Codepage::Cp437, '€'));
}
