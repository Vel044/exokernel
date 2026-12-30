//! EBS 最终取图与重试状态机。
//!
//! 此模块不分配内存、不输出日志，也不直接访问固件。回调负责读已有缓冲区、
//! 回填 DTB 和调用 EBS。首次 EBS 尝试后，状态机只允许重新取图、回填和重试。

/// 某次成功获取内存图时，固件返回的描述信息和 MapKey。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryMap {
    pub key: usize,
    pub size: usize,
    pub desc_size: usize,
    pub desc_version: u32,
}

pub enum MapResult<E> {
    Success(MemoryMap),
    TooSmall {
        required: usize,
        desc_size: usize,
        error: E,
    },
    Error(E),
}

pub enum ExitResult<E> {
    Success,
    InvalidParameter(E),
    Error(E),
}

/// 仅包含最终取图到退出启动服务需要的动作。
pub trait Operations {
    type Error;
    fn get_memory_map(&mut self) -> MapResult<Self::Error>;
    fn fill_dtb(&mut self, map: MemoryMap) -> Result<(), Self::Error>;
    fn exit_boot_services(&mut self, key: usize) -> ExitResult<Self::Error>;
}

/// 首次 EBS 之前的错误可以回收资源；之后的错误必须停止固件调用。
#[derive(Debug, PartialEq, Eq)]
pub enum Failure<E> {
    Resize { required: usize, desc_size: usize },
    BeforeExit(E),
    AfterExit(E),
}

/// 成功时只返回一次；INVALID_PARAMETER 后最多重取内存图并重试一次。
pub fn run<O: Operations>(ops: &mut O) -> Result<MemoryMap, Failure<O::Error>> {
    let mut attempted_exit = false;
    loop {
        let map = match ops.get_memory_map() {
            MapResult::Success(map) => map,
            MapResult::TooSmall {
                required,
                desc_size,
                error,
            } => {
                if attempted_exit {
                    return Err(Failure::AfterExit(error));
                }
                return Err(Failure::Resize {
                    required,
                    desc_size,
                });
            }
            MapResult::Error(error) => {
                return Err(if attempted_exit {
                    Failure::AfterExit(error)
                } else {
                    Failure::BeforeExit(error)
                })
            }
        };
        if let Err(error) = ops.fill_dtb(map) {
            return Err(if attempted_exit {
                Failure::AfterExit(error)
            } else {
                Failure::BeforeExit(error)
            });
        }
        match ops.exit_boot_services(map.key) {
            ExitResult::Success => return Ok(map),
            ExitResult::InvalidParameter(_) if !attempted_exit => attempted_exit = true,
            ExitResult::InvalidParameter(error) | ExitResult::Error(error) => {
                return Err(Failure::AfterExit(error))
            }
        }
    }
}
