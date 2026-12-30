//! 对 EBS 重试状态机进行宿主机模拟，不调用 UEFI 或分配固件资源。
#[path = "../kernel/src/boot/efi/exit.rs"]
mod exit;
use exit::{ExitResult, Failure, MapResult, MemoryMap, Operations};
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Error {
    BadKey,
    MapError,
    Small,
    DtbError,
    EbsError,
}
#[derive(Debug, PartialEq, Eq)]
enum Event {
    GetMap,
    Fill(usize),
    Exit(usize),
}
struct Mock {
    maps: VecDeque<MapResult<Error>>,
    fills: VecDeque<Result<(), Error>>,
    exits: VecDeque<ExitResult<Error>>,
    events: Vec<Event>,
}
impl Mock {
    fn new(
        maps: Vec<MapResult<Error>>,
        fills: Vec<Result<(), Error>>,
        exits: Vec<ExitResult<Error>>,
    ) -> Self {
        Self {
            maps: maps.into(),
            fills: fills.into(),
            exits: exits.into(),
            events: vec![],
        }
    }
}
impl Operations for Mock {
    type Error = Error;
    fn get_memory_map(&mut self) -> MapResult<Error> {
        self.events.push(Event::GetMap);
        self.maps.pop_front().expect("unexpected GetMemoryMap")
    }
    fn fill_dtb(&mut self, map: MemoryMap) -> Result<(), Error> {
        self.events.push(Event::Fill(map.key));
        self.fills.pop_front().expect("unexpected DTB update")
    }
    fn exit_boot_services(&mut self, key: usize) -> ExitResult<Error> {
        self.events.push(Event::Exit(key));
        self.exits.pop_front().expect("unexpected EBS")
    }
}
fn map(key: usize) -> MapResult<Error> {
    MapResult::Success(MemoryMap {
        key,
        size: 96,
        desc_size: 48,
        desc_version: 1,
    })
}
fn small() -> MapResult<Error> {
    MapResult::TooSmall {
        required: 192,
        desc_size: 48,
        error: Error::Small,
    }
}

#[test]
fn invalid_parameter_reacquires_refills_and_exits_with_new_key() {
    let mut m = Mock::new(
        vec![map(11), map(12)],
        vec![Ok(()), Ok(())],
        vec![
            ExitResult::InvalidParameter(Error::BadKey),
            ExitResult::Success,
        ],
    );
    assert_eq!(exit::run(&mut m).unwrap().key, 12);
    assert_eq!(
        m.events,
        [
            Event::GetMap,
            Event::Fill(11),
            Event::Exit(11),
            Event::GetMap,
            Event::Fill(12),
            Event::Exit(12)
        ]
    );
}
#[test]
fn retry_buffer_too_small_must_halt_not_reallocate() {
    let mut m = Mock::new(
        vec![map(1), small()],
        vec![Ok(())],
        vec![ExitResult::InvalidParameter(Error::BadKey)],
    );
    assert_eq!(exit::run(&mut m), Err(Failure::AfterExit(Error::Small)));
    assert_eq!(
        m.events,
        [Event::GetMap, Event::Fill(1), Event::Exit(1), Event::GetMap]
    );
}
#[test]
fn retry_get_map_failure_has_no_later_calls() {
    let mut m = Mock::new(
        vec![map(1), MapResult::Error(Error::MapError)],
        vec![Ok(())],
        vec![ExitResult::InvalidParameter(Error::BadKey)],
    );
    assert_eq!(exit::run(&mut m), Err(Failure::AfterExit(Error::MapError)));
    assert_eq!(
        m.events,
        [Event::GetMap, Event::Fill(1), Event::Exit(1), Event::GetMap]
    );
}
#[test]
fn retry_dtb_failure_never_calls_ebs_again() {
    let mut m = Mock::new(
        vec![map(1), map(2)],
        vec![Ok(()), Err(Error::DtbError)],
        vec![ExitResult::InvalidParameter(Error::BadKey)],
    );
    assert_eq!(exit::run(&mut m), Err(Failure::AfterExit(Error::DtbError)));
    assert_eq!(
        m.events,
        [
            Event::GetMap,
            Event::Fill(1),
            Event::Exit(1),
            Event::GetMap,
            Event::Fill(2)
        ]
    );
}
#[test]
fn second_invalid_parameter_stops_after_two_attempts() {
    let mut m = Mock::new(
        vec![map(1), map(2)],
        vec![Ok(()), Ok(())],
        vec![
            ExitResult::InvalidParameter(Error::BadKey),
            ExitResult::InvalidParameter(Error::BadKey),
        ],
    );
    assert_eq!(exit::run(&mut m), Err(Failure::AfterExit(Error::BadKey)));
    assert_eq!(
        m.events,
        [
            Event::GetMap,
            Event::Fill(1),
            Event::Exit(1),
            Event::GetMap,
            Event::Fill(2),
            Event::Exit(2)
        ]
    );
}
#[test]
fn non_invalid_parameter_ebs_failure_is_always_after_exit() {
    let mut m = Mock::new(
        vec![map(1)],
        vec![Ok(())],
        vec![ExitResult::Error(Error::EbsError)],
    );
    assert_eq!(exit::run(&mut m), Err(Failure::AfterExit(Error::EbsError)));
    assert_eq!(m.events, [Event::GetMap, Event::Fill(1), Event::Exit(1)]);
}
#[test]
fn pre_exit_failures_allow_cleanup_and_buffer_growth() {
    let mut m = Mock::new(vec![small()], vec![], vec![]);
    assert_eq!(
        exit::run(&mut m),
        Err(Failure::Resize {
            required: 192,
            desc_size: 48
        })
    );
    assert_eq!(m.events, [Event::GetMap]);
    let mut m = Mock::new(vec![MapResult::Error(Error::MapError)], vec![], vec![]);
    assert_eq!(exit::run(&mut m), Err(Failure::BeforeExit(Error::MapError)));
    let mut m = Mock::new(vec![map(1)], vec![Err(Error::DtbError)], vec![]);
    assert_eq!(exit::run(&mut m), Err(Failure::BeforeExit(Error::DtbError)));
    assert_eq!(m.events, [Event::GetMap, Event::Fill(1)]);
}
#[test]
fn success_does_not_call_more_firmware() {
    let mut m = Mock::new(vec![map(9)], vec![Ok(())], vec![ExitResult::Success]);
    assert_eq!(exit::run(&mut m).unwrap().key, 9);
    assert_eq!(m.events, [Event::GetMap, Event::Fill(9), Event::Exit(9)]);
}
