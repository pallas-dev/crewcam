//! A small wrapper over WinML (Windows.AI.MachineLearning), the ONNX
//! runtime built into Windows, shared by the face models.

use crate::FaceError;
use windows::{
    AI::MachineLearning::{
        LearningModel, LearningModelBinding, LearningModelDevice, LearningModelDeviceKind,
        LearningModelEvaluationResult, LearningModelSession, LearningModelSessionOptions,
        TensorFeatureDescriptor, TensorFloat,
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

/// One thread per session: the models run a few times a second per source
/// and must not spread over every core while a game is running.
const THREADS: u32 = 1;

pub(crate) struct Session {
    session: LearningModelSession,
    input: HSTRING,
    /// Input tensor shape; -1 (or 0) where the model leaves it free.
    pub input_shape: Vec<i64>,
    /// Name of the first output.
    pub output: HSTRING,
    what: &'static str,
}

/// Evaluation outputs, read by name.
pub(crate) struct Outputs {
    result: LearningModelEvaluationResult,
    what: &'static str,
}

impl Outputs {
    pub fn read(&self, name: &HSTRING) -> Result<Vec<f32>, FaceError> {
        let err =
            |e: windows::core::Error| FaceError::Detect(format!("{}: {}", self.what, e.message()));
        let view = self
            .result
            .Outputs()
            .and_then(|o| o.Lookup(name))
            .and_then(|v| v.cast::<TensorFloat>())
            .and_then(|t| t.GetAsVectorView())
            .map_err(err)?;
        let mut buf = vec![0f32; view.Size().map_err(err)? as usize];
        view.GetMany(0, &mut buf).map_err(err)?;
        Ok(buf)
    }
}

fn load(bytes: &[u8]) -> windows::core::Result<LearningModel> {
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(bytes)?;
    writer.StoreAsync()?.join()?;
    writer.DetachStream()?;
    stream.Seek(0)?;
    LearningModel::LoadFromStream(&RandomAccessStreamReference::CreateFromStream(&stream)?)
}

impl Session {
    /// Loads an ONNX model from memory onto the CPU. `what` names it in errors.
    pub fn new(model: &[u8], what: &'static str) -> Result<Self, FaceError> {
        let err = |e: windows::core::Error| FaceError::Init(format!("{what}: {}", e.message()));
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        let model = load(model).map_err(err)?;
        let feature = model
            .InputFeatures()
            .and_then(|f| f.GetAt(0))
            .map_err(err)?;
        let input = feature.Name().map_err(err)?;
        let input_shape = feature
            .cast::<TensorFeatureDescriptor>()
            .and_then(|t| t.Shape())
            .map_err(err)?
            .into_iter()
            .collect();
        let output = model
            .OutputFeatures()
            .and_then(|f| f.GetAt(0))
            .and_then(|f| f.Name())
            .map_err(err)?;
        let device = LearningModelDevice::Create(LearningModelDeviceKind::Cpu).map_err(err)?;
        let options = LearningModelSessionOptions::new().map_err(err)?;
        if let Ok(native) = options.cast::<ILearningModelSessionOptionsNative>() {
            // Older Windows builds lack it; the default thread pool still works.
            let _ = unsafe { native.set_intra_op_num_threads_override(THREADS) };
        }
        let session = LearningModelSession::CreateFromModelOnDeviceWithSessionOptions(
            &model, &device, &options,
        )
        .map_err(err)?;
        Ok(Self {
            session,
            input,
            input_shape,
            output,
            what,
        })
    }

    /// Runs the model on one float tensor.
    pub fn run(&self, shape: &[i64], data: &[f32]) -> Result<Outputs, FaceError> {
        let what = self.what;
        let err = |e: windows::core::Error| FaceError::Detect(format!("{what}: {}", e.message()));
        let tensor = TensorFloat::CreateFromShapeArrayAndDataArray(shape, data).map_err(err)?;
        let binding = LearningModelBinding::CreateFromSession(&self.session).map_err(err)?;
        binding
            .Bind(&self.input, &tensor.cast::<IInspectable>().map_err(err)?)
            .map_err(err)?;
        let result = self
            .session
            .Evaluate(&binding, &HSTRING::new())
            .map_err(err)?;
        Ok(Outputs { result, what })
    }
}
