//! Daftar model wajah terkunci pada revisi OpenCV Zoo: ukuran dan SHA-256 yang diperiksa sebelum
//! model dimuat. Pengunduhannya lewat `scripts/fetch_assets.py face-models`.

/// Satu berkas model terkunci: ukuran dan SHA-256 diperiksa sebelum memakai nama akhir.
#[derive(Debug, Clone, Copy)]
pub struct ModelFile {
    pub role: &'static str,
    pub name: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    pub url: &'static str,
}

pub const MODEL_FILES: [ModelFile; 2] = [
    ModelFile {
        role: "detector",
        name: "face_detection_yunet_2023mar.onnx",
        size: 232_589,
        sha256: "8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4",
        url: "https://media.githubusercontent.com/media/opencv/opencv_zoo/48b10fa505aeb51fbd127fc60a5c660040e823b7/models/face_detection_yunet/face_detection_yunet_2023mar.onnx",
    },
    ModelFile {
        role: "recognizer",
        name: "face_recognition_sface_2021dec.onnx",
        size: 38_696_353,
        sha256: "0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79",
        url: "https://media.githubusercontent.com/media/opencv/opencv_zoo/48b10fa505aeb51fbd127fc60a5c660040e823b7/models/face_recognition_sface/face_recognition_sface_2021dec.onnx",
    },
];
