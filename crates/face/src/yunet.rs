//! YuNet face detector (OpenCV Zoo, MIT) run with WinML, the ONNX runtime
//! built into Windows, so there is no runtime DLL to ship.
//!
//! The model takes a BGR image (0??55 floats, NCHW, sides padded to a
//! multiple of 32) and outputs, for strides 8/16/32, per-cell class and
//! objectness scores and box offsets. Decoding follows OpenCV's
//! `FaceDetectorYN`.

use crate::{FaceError, Image, Rect};
use windows::{
    AI::MachineLearning::{
        LearningModel, LearningModelBinding, LearningModelDevice, LearningModelDeviceKind,
        LearningModelSession, LearningModelSessionOptions, TensorFeatureDescriptor, TensorFloat,
    },
    Storage::Streams::{DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference},
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize},
    core::{HRESULT, HSTRING, IInspectable, IUnknown, IUnknown_Vtbl, Interface},
};

/// `ILearningModelSessionOptionsNative` (windows.ai.machinelearning.native.h),
/// not in the generated bindings. Lets us cap the CPU threads a session uses.
#[windows_core::interface("c71e953f-37b4-4564-8658-d8396866db0d")]
unsafe trait ILearningModelSessionOptionsNative: IUnknown {
    fn set_intra_op_num_threads_override(&self, threads: u32) -> HRESULT;
}

/// One thread per session: detection runs a few times a second per source
/// and must not spread over every core while a game is running.
const THREADS: u32 = 1;

static MODEL: &[u8] = include_bytes!("../models/face_detection_yunet_2023mar.onnx");

const STRIDES: [usize; 3] = [8, 16, 32];
const NMS_IOU: f32 = 0.3;

fn init_err(e: windows::core::Error) -> FaceError {
    FaceError::Init(format!("YuNet: {}", e.message()))
}

fn detect_err(e: windows::core::Error) -> FaceError {
    FaceError::Detect(format!("YuNet: {}", e.message()))
}

pub struct YuNet {
    session: LearningModelSession,
    input: HSTRING,
    /// Input size if the model fixes it, else any multiple of 32.
    fixed: Option<(usize, usize)>,
    pub threshold: f32,
}

fn load_model() -> windows::core::Result<LearningModel> {
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(MODEL)?;
    writer.StoreAsync()?.join()?;
    writer.DetachStream()?;
    stream.Seek(0)?;
    LearningModel::LoadFromStream(&RandomAccessStreamReference::CreateFromStream(&stream)?)
}

impl YuNet {
    pub fn new(threshold: f32) -> Result<Self, FaceError> {
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        let model = load_model().map_err(init_err)?;
        let feature = model
            .InputFeatures()
            .and_then(|f| f.GetAt(0))
            .map_err(init_err)?;
        let input = feature.Name().map_err(init_err)?;
        let shape: Vec<i64> = feature
            .cast::<TensorFeatureDescriptor>()
            .and_then(|t| t.Shape())
            .map_err(init_err)?
            .into_iter()
            .collect();
        let fixed = match shape.as_slice() {
            [_, _, h, w] if *h > 0 && *w > 0 => Some((*w as usize, *h as usize)),
            _ => None,
        };
        let device = LearningModelDevice::Create(LearningModelDeviceKind::Cpu).map_err(init_err)?;
        let options = LearningModelSessionOptions::new().map_err(init_err)?;
        if let Ok(native) = options.cast::<ILearningModelSessionOptionsNative>() {
            // Older Windows builds lack it; the default thread pool still works.
            let _ = unsafe { native.set_intra_op_num_threads_override(THREADS) };
        }
        let session = LearningModelSession::CreateFromModelOnDeviceWithSessionOptions(
            &model, &device, &options,
        )
        .map_err(init_err)?;
        Ok(Self {
            session,
            input,
            fixed,
            threshold,
        })
    }

    /// Model input size for an image: the fixed size, or the image padded
    /// up to multiples of 32.
    fn input_size(&self, w: usize, h: usize) -> (usize, usize) {
        self.fixed
            .unwrap_or((w.div_ceil(32) * 32, h.div_ceil(32) * 32))
    }

    pub fn detect(&mut self, image: &Image) -> Result<Vec<(Rect, f32)>, FaceError> {
        let (w, h) = (image.width as usize, image.height as usize);
        if w == 0 || h == 0 || image.bgra.len() < w * h * 4 {
            return Ok(Vec::new());
        }
        let (iw, ih) = self.input_size(w, h);
        // With a fixed input, scale the image to fit (keeping its aspect).
        let scale = (iw as f32 / w as f32).min(ih as f32 / h as f32).min(1.0);
        let (sw, sh) = (
            ((w as f32 * scale) as usize).max(1),
            ((h as f32 * scale) as usize).max(1),
        );
        let plane = iw * ih;
        let mut data = vec![0f32; plane * 3];
        for y in 0..sh {
            let src_y = (y as f32 / scale) as usize;
            let row = &image.bgra[src_y.min(h - 1) * w * 4..];
            for x in 0..sw {
                let src_x = ((x as f32 / scale) as usize).min(w - 1);
                let p = &row[src_x * 4..src_x * 4 + 3];
                let i = y * iw + x;
                data[i] = p[0] as f32; // B
                data[plane + i] = p[1] as f32; // G
                data[2 * plane + i] = p[2] as f32; // R
            }
        }

        let tensor =
            TensorFloat::CreateFromShapeArrayAndDataArray(&[1, 3, ih as i64, iw as i64], &data)
                .map_err(detect_err)?;
        let binding = LearningModelBinding::CreateFromSession(&self.session).map_err(detect_err)?;
        binding
            .Bind(
                &self.input,
                &tensor.cast::<IInspectable>().map_err(detect_err)?,
            )
            .map_err(detect_err)?;
        let result = self
            .session
            .Evaluate(&binding, &HSTRING::new())
            .map_err(detect_err)?;
        let outputs = result.Outputs().map_err(detect_err)?;
        let read = |name: String| -> Result<Vec<f32>, FaceError> {
            let view = outputs
                .Lookup(&HSTRING::from(name))
                .and_then(|v| v.cast::<TensorFloat>())
                .and_then(|t| t.GetAsVectorView())
                .map_err(detect_err)?;
            let mut buf = vec![0f32; view.Size().map_err(detect_err)? as usize];
            view.GetMany(0, &mut buf).map_err(detect_err)?;
            Ok(buf)
        };

        let mut found = Vec::new();
        for stride in STRIDES {
            let cls = read(format!("cls_{stride}"))?;
            let obj = read(format!("obj_{stride}"))?;
            let bbox = read(format!("bbox_{stride}"))?;
            let cols = iw / stride;
            let rows = ih / stride;
            for r in 0..rows {
                for c in 0..cols {
                    let i = r * cols + c;
                    let (Some(&cl), Some(&ob)) = (cls.get(i), obj.get(i)) else {
                        continue;
                    };
                    let score = (cl.clamp(0.0, 1.0) * ob.clamp(0.0, 1.0)).sqrt();
                    if score < self.threshold || bbox.len() < i * 4 + 4 {
                        continue;
                    }
                    let s = stride as f32;
                    let cx = (c as f32 + bbox[i * 4]) * s;
                    let cy = (r as f32 + bbox[i * 4 + 1]) * s;
                    let bw = bbox[i * 4 + 2].exp() * s;
                    let bh = bbox[i * 4 + 3].exp() * s;
                    // Back to normalized coordinates of the original image.
                    let (nw, nh) = (sw as f32, sh as f32);
                    found.push((
                        Rect {
                            x: ((cx - bw / 2.0) / nw).clamp(0.0, 1.0),
                            y: ((cy - bh / 2.0) / nh).clamp(0.0, 1.0),
                            w: (bw / nw).min(1.0),
                            h: (bh / nh).min(1.0),
                        },
                        score,
                    ));
                }
            }
        }
        Ok(crate::nms(found, NMS_IOU))
    }
}
