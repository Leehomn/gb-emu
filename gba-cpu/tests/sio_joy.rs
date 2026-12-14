use gba_cpu::Bus;

const RCNT: u32 = 0x0400_0134;
const CNT: u32 = 0x0400_0140;
const RECV: u32 = 0x0400_0150;
const TRANS: u32 = 0x0400_0154;
const STAT: u32 = 0x0400_0158;
const IF: u32 = 0x0400_0202;

fn joy() -> Bus {
    let mut b = Bus::new(&[]);
    b.write_half(RCNT, 0xc000).unwrap();
    b
}

#[test]
fn completion_flags_acknowledge_independently() {
    let mut b = joy();
    b.joy_receive_frame(0xff, &[]).unwrap();
    b.joy_receive_frame(0x15, &[0; 4]).unwrap();
    b.joy_receive_frame(0x14, &[]).unwrap();
    assert_eq!(b.read_half(IF), Ok(0));
    b.write_byte(CNT, 0xfa).unwrap();
    b.write_byte(CNT + 1, 0xff).unwrap();
    assert_eq!(b.read_half(CNT), Ok(0x45));
    b.write_half(CNT, 0x45).unwrap();
    assert_eq!(b.read_half(CNT), Ok(0x40));
}

#[test]
fn local_access_updates_status_by_direction() {
    let mut b = joy();
    b.write_half(STAT, 0xffff).unwrap();
    assert_eq!(b.read_half(STAT), Ok(0));
    b.write_byte(TRANS + 3, 0xaa).unwrap();
    assert_eq!(b.read_word(TRANS), Ok(0));
    assert_eq!(b.read_half(STAT), Ok(0x08));
    b.joy_receive_frame(0x15, &[1, 2, 3, 4]).unwrap();
    b.write_byte(RECV + 2, 0xbb).unwrap();
    assert_eq!(b.read_half(STAT), Ok(0x0a));
    assert_eq!(b.read_word(RECV), Ok(0x04030201));
    assert_eq!(b.read_half(STAT), Ok(0x08));
    assert_eq!(b.read_half(CNT), Ok(2));
    assert_eq!(b.joy_receive_frame(0x14, &[]), Some(vec![0, 0, 0, 0xaa, 0]));
}

#[test]
fn commands_return_post_command_status() {
    let mut b = joy();
    b.write_word(TRANS, 0x12345678).unwrap();
    assert_eq!(b.joy_receive_frame(0, &[]), Some(vec![0, 4, 8]));
    assert_eq!(b.joy_receive_frame(0x15, &[1, 2, 3, 4]), Some(vec![10]));
    assert_eq!(b.joy_receive_frame(0x14, &[]), Some(vec![0x78, 0x56, 0x34, 0x12, 2]));
    b.write_half(CNT, 0x40).unwrap();
    assert_eq!(b.joy_receive_frame(0xff, &[]), Some(vec![0, 4, 0]));
    assert_eq!(b.read_half(CNT), Ok(0x41));
    assert_eq!(b.read_half(IF), Ok(128));
    assert_eq!(b.read_word(RECV), Ok(0));
}

#[test]
fn only_joy_mode_accepts_complete_frames() {
    let mut b = joy();
    b.write_half(RCNT, 0xffff).unwrap();
    assert_eq!(b.read_half(RCNT), Ok(0xc1fc));
    assert_eq!(b.joy_receive_frame(0x15, &[1; 3]), None);
    assert_eq!(b.joy_receive_frame(0x10, &[]), None);
    assert_eq!(b.read_half(CNT), Ok(0));
    for mode in [0x8000, 0x4000, 0] {
        b.write_half(RCNT, mode).unwrap();
        assert_eq!(b.joy_receive_frame(0xff, &[]), None);
    }
}

#[test]
fn joy_control_is_visible_across_modes_and_data_is_directional() {
    let mut b = Bus::new(&[]);
    b.write_half(CNT, 0xffff).unwrap();
    assert_eq!(b.read_half(CNT), Ok(0x40));
    for mode in [0, 0xc000] {
        b.write_half(RCNT, mode).unwrap();
        b.write_half(RECV, 0xbeef).unwrap();
        b.write_half(TRANS, 0xcafe).unwrap();
        assert_eq!(b.read_half(RECV), Ok(0));
        assert_eq!(b.read_half(TRANS), Ok(0));
    }
    assert_eq!(b.joy_receive_frame(0x14, &[]), Some(vec![0xfe, 0xca, 0, 0, 0]));
}
