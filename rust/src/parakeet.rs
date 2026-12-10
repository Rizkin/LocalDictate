//! NVIDIA Parakeet-TDT 0.6B v2 on ONNX Runtime. Four files in one folder: `nemo128.onnx`
//! (log-mel preprocessor), the encoder, `decoder_joint` and `vocab.txt`. Greedy TDT decoding
//! follows onnx-asr: each step picks a token and a duration, and the duration moves the frame.

use ort::session::Session;
use ort::value::Tensor;
use std::path::{Path, PathBuf};

use crate::audio::pcm16_to_float32;
use crate::engine::BatchModel;

const STATE_LAYERS: usize = 2;
const STATE_WIDTH: usize = 640;
const MAX_TOKENS_PER_STEP: usize = 10;

pub const PARAKEET_FILES_HINT: &str =
    "nemo128.onnx, encoder-model(.int8).onnx, decoder_joint-model(.int8).onnx, vocab.txt";

pub const PARAKEET_FOLDER: &str = "parakeet-tdt-0.6b-v2";

pub fn resolve_parakeet_dir(explicit: &str) -> PathBuf {
    resolve_parakeet_dir_in(explicit, "")
}

pub fn resolve_parakeet_dir_in(explicit: &str, models_dir: &str) -> PathBuf {
    if !explicit.trim().is_empty() {
        return PathBuf::from(explicit.trim());
    }
    if let Ok(env_dir) = std::env::var("LOCALDICTATE_PARAKEET_MODEL_DIR") {
        if !env_dir.trim().is_empty() {
            return PathBuf::from(env_dir);
        }
    }
    if let Some(found) = crate::config::existing_model_folder(models_dir, PARAKEET_FOLDER, |dir| find_files(dir).is_some()) {
        return found;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let bundled = dir.join("models").join(PARAKEET_FOLDER);
            if find_files(&bundled).is_some() {
                return bundled;
            }
        }
    }
    crate::config::model_folder(models_dir, PARAKEET_FOLDER)
}

fn pick(dir: &Path, int8: &str, fp32: &str) -> Option<PathBuf> {
    [int8, fp32].iter().map(|n| dir.join(n)).find(|p| p.is_file())
}

struct Files {
    pre: PathBuf,
    enc: PathBuf,
    dec: PathBuf,
    vocab: PathBuf,
}

fn find_files(dir: &Path) -> Option<Files> {
    let pre = dir.join("nemo128.onnx");
    let vocab = dir.join("vocab.txt");
    if !pre.is_file() || !vocab.is_file() {
        return None;
    }
    Some(Files {
        pre,
        vocab,
        enc: pick(dir, "encoder-model.int8.onnx", "encoder-model.onnx")?,
        dec: pick(dir, "decoder_joint-model.int8.onnx", "decoder_joint-model.onnx")?,
    })
}

pub struct ParakeetSession {
    pre: Session,
    enc: Session,
    dec: Session,
    vocab: Vec<String>,
    blank: usize,
}

pub struct ParakeetModel {
    dir: PathBuf,
    loaded: Option<ParakeetSession>,
}

impl ParakeetModel {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, loaded: None }
    }
}

fn e<T: std::fmt::Display>(what: &'static str) -> impl FnOnce(T) -> String {
    move |err| format!("Parakeet {what}: {err}")
}

fn init_ort_once() -> Result<(), String> {
    use std::sync::OnceLock;
    static INIT: OnceLock<Result<(), String>> = OnceLock::new();
    INIT.get_or_init(|| {
        // moonshine.dll already ships a matching onnxruntime.dll beside it; reuse that file.
        if std::env::var_os("ORT_DYLIB_PATH").is_none() {
            let dll = crate::moonshine::resolve_moonshine_dll_path();
            if let Some(dir) = dll.parent() {
                let ort_dll = dir.join("onnxruntime.dll");
                if ort_dll.is_file() {
                    std::env::set_var("ORT_DYLIB_PATH", ort_dll);
                }
            }
        }
        Ok(())
    })
    .clone()
}

fn session(path: &Path, threads: usize) -> Result<Session, String> {
    Session::builder()
        .map_err(e("session builder"))?
        .with_intra_threads(threads)
        .map_err(e("threads"))?
        .commit_from_file(path)
        .map_err(e("model load"))
}

fn argmax(xs: &[f32]) -> usize {
    let mut best = 0;
    for (i, v) in xs.iter().enumerate() {
        if *v > xs[best] {
            best = i;
        }
    }
    best
}

impl ParakeetSession {
    /// Load all four model files from `dir`.
    pub fn open(dir: &Path) -> Result<Self, String> {
        let files = find_files(dir).ok_or_else(|| {
            format!("Parakeet model files not found in {} (need {PARAKEET_FILES_HINT})", dir.display())
        })?;
        Self::open_files(&files)
    }

    fn open_files(files: &Files) -> Result<Self, String> {
        init_ort_once()?;
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
        let text = std::fs::read_to_string(&files.vocab).map_err(e("vocab"))?;
        let mut vocab: Vec<String> = Vec::new();
        for line in text.lines() {
            let (tok, id) = line.rsplit_once(' ').ok_or("Parakeet vocab line malformed")?;
            let id: usize = id.trim().parse().map_err(e("vocab id"))?;
            if vocab.len() <= id {
                vocab.resize(id + 1, String::new());
            }
            vocab[id] = tok.replace('\u{2581}', " ");
        }
        let blank = vocab
            .iter()
            .position(|t| t == "<blk>")
            .ok_or("Parakeet vocab has no <blk> token")?;
        Ok(Self {
            pre: session(&files.pre, 1)?,
            enc: session(&files.enc, threads)?,
            dec: session(&files.dec, 1)?,
            vocab,
            blank,
        })
    }

    pub fn transcribe(&mut self, audio: Vec<f32>) -> Result<String, String> {
        let n = audio.len();
        let wav = Tensor::from_array(([1usize, n], audio)).map_err(e("input"))?;
        let wav_len = Tensor::from_array(([1usize], vec![n as i64])).map_err(e("input"))?;
        let pre_out = self
            .pre
            .run(ort::inputs!["waveforms" => wav, "waveforms_lens" => wav_len])
            .map_err(e("preprocess"))?;
        let (fshape, feats) = pre_out["features"].try_extract_tensor::<f32>().map_err(e("features"))?;
        let (_, flens) = pre_out["features_lens"].try_extract_tensor::<i64>().map_err(e("features_lens"))?;
        let feat_shape: Vec<usize> = fshape.iter().map(|d| *d as usize).collect();
        let feat_tensor = Tensor::from_array((feat_shape, feats.to_vec())).map_err(e("input"))?;
        let len_tensor = Tensor::from_array(([1usize], vec![flens[0]])).map_err(e("input"))?;

        let enc_out = self
            .enc
            .run(ort::inputs!["audio_signal" => feat_tensor, "length" => len_tensor])
            .map_err(e("encode"))?;
        let (eshape, enc) = enc_out["outputs"].try_extract_tensor::<f32>().map_err(e("encoder output"))?;
        let (_, elens) = enc_out["encoded_lengths"].try_extract_tensor::<i64>().map_err(e("encoded_lengths"))?;
        let dim = eshape[1] as usize;
        let frames = eshape[2] as usize;
        let enc_len = (elens[0] as usize).min(frames);

        let vocab_size = self.vocab.len();
        let mut state1 = vec![0f32; STATE_LAYERS * STATE_WIDTH];
        let mut state2 = vec![0f32; STATE_LAYERS * STATE_WIDTH];
        let mut tokens: Vec<usize> = Vec::new();
        let mut frame = vec![0f32; dim];
        let mut t = 0usize;
        let mut emitted = 0usize;

        while t < enc_len {
            for d in 0..dim {
                frame[d] = enc[d * frames + t];
            }
            let prev = tokens.last().copied().unwrap_or(self.blank) as i32;
            let st_shape = [STATE_LAYERS, 1usize, STATE_WIDTH];
            let out = self
                .dec
                .run(ort::inputs![
                    "encoder_outputs" => Tensor::from_array(([1usize, dim, 1usize], frame.clone())).map_err(e("input"))?,
                    "targets" => Tensor::from_array(([1usize, 1usize], vec![prev])).map_err(e("input"))?,
                    "target_length" => Tensor::from_array(([1usize], vec![1i32])).map_err(e("input"))?,
                    "input_states_1" => Tensor::from_array((st_shape, state1.clone())).map_err(e("input"))?,
                    "input_states_2" => Tensor::from_array((st_shape, state2.clone())).map_err(e("input"))?,
                ])
                .map_err(e("decode"))?;
            let (_, logits) = out["outputs"].try_extract_tensor::<f32>().map_err(e("logits"))?;
            let token = argmax(&logits[..vocab_size]);
            let step = argmax(&logits[vocab_size..]);
            if token != self.blank {
                let (_, s1) = out["output_states_1"].try_extract_tensor::<f32>().map_err(e("state"))?;
                let (_, s2) = out["output_states_2"].try_extract_tensor::<f32>().map_err(e("state"))?;
                state1.copy_from_slice(s1);
                state2.copy_from_slice(s2);
                tokens.push(token);
                emitted += 1;
            }
            if step > 0 {
                t += step;
                emitted = 0;
            } else if token == self.blank || emitted == MAX_TOKENS_PER_STEP {
                t += 1;
                emitted = 0;
            }
        }

        let text: String = tokens.iter().map(|&i| self.vocab[i].as_str()).collect();
        Ok(text.trim().to_string())
    }
}

impl BatchModel for ParakeetModel {
    fn is_ready(&self) -> bool {
        find_files(&self.dir).is_some()
    }

    fn is_loaded(&self) -> bool {
        self.loaded.is_some()
    }

    fn describe(&self) -> String {
        self.dir.to_string_lossy().into_owned()
    }

    fn load(&mut self) -> Result<(), String> {
        if self.loaded.is_some() {
            return Ok(());
        }
        let files = find_files(&self.dir).ok_or_else(|| {
            format!("Parakeet model files not found in {} (need {PARAKEET_FILES_HINT})", self.dir.display())
        })?;
        self.loaded = Some(ParakeetSession::open_files(&files)?);
        Ok(())
    }

    fn transcribe(&mut self, pcm16: &[u8]) -> Result<String, String> {
        let audio = pcm16_to_float32(pcm16)?;
        if audio.is_empty() {
            return Ok(String::new());
        }
        self.load()?;
        self.loaded.as_mut().ok_or("Parakeet not loaded")?.transcribe(audio)
    }

    fn unload(&mut self) {
        self.loaded = None;
    }
}
