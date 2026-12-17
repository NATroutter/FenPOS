use fenpos_agent::markup::model::Image;

#[test]
fn refuses_a_rectangle_taller_than_the_command_can_declare() {
    let refusal = Image::new(8, 65_536, vec![0u8; 65_536]).unwrap_err();
    assert!(refusal.message().contains("65535"), "{}", refusal.message());
}

#[test]
fn refuses_a_rectangle_wider_than_any_paper() {
    assert!(Image::new(4_097, 1, vec![0u8; 513]).is_err());
}

#[test]
fn accepts_a_rectangle_at_the_limits() {
    assert!(Image::new(4_096, 1, vec![0u8; 512]).is_ok());
}

#[test]
fn refuses_an_image_without_dots() {
    let refusal = Image::new(0, 3, Vec::new()).unwrap_err();
    assert_eq!(refusal.message(), "an image must have dots, not 0x3");
}

#[test]
fn refuses_a_raster_of_the_wrong_length() {
    let refusal = Image::new(9, 2, vec![0u8; 3]).unwrap_err();
    assert_eq!(refusal.message(), "a 9x2 image is 4 bytes of dots, got 3");
}
