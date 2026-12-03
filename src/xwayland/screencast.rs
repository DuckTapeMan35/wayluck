use pipewire::{
    self as pw,
    context::ContextRc,
    core::CoreRc,
    main_loop::MainLoopRc,
    properties::properties,
    spa::{
        self,
        buffer::DataType,
        param::{
            ParamType,
            format::{FormatProperties, MediaSubtype, MediaType},
            format_utils,
            video::{VideoFormat, VideoInfoRaw},
        },
        pod::{self, Pod, serialize::PodSerializer},
        utils::{Choice, ChoiceEnum, ChoiceFlags, Direction, Fraction, Rectangle, SpaTypes},
    },
    stream::{StreamFlags, StreamListener, StreamRc},
};
use std::{
    io::Cursor,
    os::fd::OwnedFd,
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// How long the first frames may take to come.
const FIRST_FRAMES: Duration = Duration::from_secs(1);

#[derive(Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

pub struct Frames {
    latest: Arc<Latest>,
    stop: pw::channel::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Latest {
    frames: Mutex<Vec<Option<Frame>>>,
    came: Condvar,
}

struct Receiving {
    index: usize,
    format: VideoInfoRaw,
    latest: Arc<Latest>,
}

impl Frames {
    pub fn start(pipewire: OwnedFd, nodes: Vec<u32>) -> Option<Frames> {
        let latest = Arc::new(Latest::default());
        *latest.frames.lock().ok()? = vec![None; nodes.len()];
        let (stop, stopped) = pw::channel::channel();
        let receiving = latest.clone();
        let thread = thread::Builder::new()
            .name("X screen frames".into())
            .spawn(move || {
                if let Err(e) = receive(pipewire, &nodes, receiving, stopped) {
                    tracing::warn!("X screen: no frames: {e}");
                }
            });
        let thread = (thread.inspect_err(|e| tracing::warn!("X screen: no frames: {e}"))).ok()?;
        Some(Frames {
            latest,
            stop,
            thread: Some(thread),
        })
    }

    pub fn latest(&self) -> Vec<Option<Frame>> {
        let until = Instant::now() + FIRST_FRAMES;
        let Ok(mut frames) = self.latest.frames.lock() else {
            return Vec::new();
        };
        while frames.iter().any(Option::is_none) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let Ok((more, _)) = self.latest.came.wait_timeout(frames, left) else {
                return Vec::new();
            };
            frames = more;
        }
        frames.clone()
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn receive(
    pipewire: OwnedFd,
    nodes: &[u32],
    latest: Arc<Latest>,
    stopped: pw::channel::Receiver<()>,
) -> Result<(), pw::Error> {
    pw::init();
    let main_loop = MainLoopRc::new(None)?;
    let context = ContextRc::new(&main_loop, None)?;
    let core = context.connect_fd_rc(pipewire, None)?;
    let quit = main_loop.clone();
    let _stopped = stopped.attach(main_loop.loop_(), move |()| quit.quit());
    let kept: Vec<_> = (nodes.iter().enumerate())
        .map(|(index, &node)| stream(&core, node, index, &latest))
        .collect::<Result<_, _>>()?;
    main_loop.run();
    drop(kept);
    Ok(())
}

fn stream(
    core: &CoreRc,
    node: u32,
    index: usize,
    latest: &Arc<Latest>,
) -> Result<(StreamRc, StreamListener<Receiving>), pw::Error> {
    let properties = properties! {
        *pw::keys::MEDIA_TYPE => "Video",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Screen",
    };
    let stream = StreamRc::new(core.clone(), "wayluck X screen", properties)?;
    let receiving = Receiving {
        index,
        format: VideoInfoRaw::default(),
        latest: latest.clone(),
    };
    let listener = (stream.add_local_listener_with_user_data(receiving))
        .param_changed(|stream, receiving, id, param| {
            if id == ParamType::Format.as_raw()
                && let Some(param) = param
            {
                receiving.format_changed(param);
                let buffers = buffers();
                if let Some(buffers) = Pod::from_bytes(&buffers) {
                    let _ = stream.update_params(&mut [buffers]);
                }
            }
        })
        .process(|stream, receiving| {
            if let Some(mut buffer) = stream.dequeue_buffer()
                && let Some(data) = buffer.datas_mut().first_mut()
            {
                receiving.came(data);
            }
        })
        .register()?;
    let formats = formats();
    let mut params = [Pod::from_bytes(&formats).ok_or(pw::Error::CreationFailed)?];
    let flags = StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS;
    stream.connect(Direction::Input, Some(node), flags, &mut params)?;
    Ok((stream, listener))
}

impl Receiving {
    fn format_changed(&mut self, param: &Pod) {
        let Ok((MediaType::Video, MediaSubtype::Raw)) = format_utils::parse_format(param) else {
            return;
        };
        let _ = self.format.parse(param);
    }

    fn came(&mut self, data: &mut spa::buffer::Data) {
        let size = self.format.size();
        let (width, height) = (size.width, size.height);
        if width == 0 || height == 0 {
            return;
        }
        let (offset, stride) = (
            data.chunk().offset() as usize,
            data.chunk().stride() as usize,
        );
        let swap = match self.format.format() {
            VideoFormat::BGRx | VideoFormat::BGRA => false,
            VideoFormat::RGBx | VideoFormat::RGBA => true,
            _ => return,
        };
        let Some(bytes) = data.data() else {
            return;
        };
        let row = width as usize * 4;
        let mut pixels = Vec::with_capacity(row * height as usize);
        for y in 0..height as usize {
            let start = offset + y * stride;
            let Some(source) = bytes.get(start..start + row) else {
                return;
            };
            pixels.extend_from_slice(source);
        }
        if swap {
            pixels.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
        }
        let frame = Frame {
            width,
            height,
            pixels,
        };
        if let Ok(mut frames) = self.latest.frames.lock() {
            frames[self.index] = Some(frame);
            self.latest.came.notify_all();
        }
    }
}

fn buffers() -> Vec<u8> {
    let memory = (1 << DataType::MemPtr.as_raw()) | (1 << DataType::MemFd.as_raw());
    let data_types = Choice(
        ChoiceFlags::empty(),
        ChoiceEnum::Flags {
            default: memory,
            flags: vec![memory],
        },
    );
    let object = pod::Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: ParamType::Buffers.as_raw(),
        properties: vec![pod::Property {
            key: spa::sys::SPA_PARAM_BUFFERS_dataType,
            flags: pod::PropertyFlags::empty(),
            value: pod::Value::Choice(pod::ChoiceValue::Int(data_types)),
        }],
    };
    serialize(object)
}

fn formats() -> Vec<u8> {
    let object = pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
        pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        pod::property!(
            FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::BGRA,
            VideoFormat::RGBx,
            VideoFormat::RGBA,
        ),
        pod::property!(
            FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            Rectangle {
                width: 1920,
                height: 1080
            },
            Rectangle {
                width: 1,
                height: 1
            },
            Rectangle {
                width: 16384,
                height: 16384
            }
        ),
        pod::property!(
            FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            Fraction { num: 30, denom: 1 },
            Fraction { num: 0, denom: 1 },
            Fraction {
                num: 1000,
                denom: 1
            }
        ),
    );
    serialize(object)
}

fn serialize(object: pod::Object) -> Vec<u8> {
    let serialized = PodSerializer::serialize(Cursor::new(Vec::new()), &pod::Value::Object(object));
    serialized.map(|(c, _)| c.into_inner()).unwrap_or_default()
}
