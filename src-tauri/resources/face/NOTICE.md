# Face tracking models

These files let MyEasyRecorder track faces locally, on every platform, with no network access:

| File | Model | Input → output |
| --- | --- | --- |
| `face_detector.onnx` + `.data` | MediaPipe BlazeFace (back-camera, full range) | 256×256 RGB → 896 anchors (box + 6 keypoints), scores |
| `face_landmark_detector.onnx` + `.data` | MediaPipe Face Mesh | 192×192 RGB face crop → 468 3D landmarks, face score |

Origin: Google MediaPipe models, licensed under the Apache License 2.0
(https://www.apache.org/licenses/LICENSE-2.0). The ONNX files come from Qualcomm AI Hub's export
of "MediaPipe-Face-Detection", release v0.68.0:

https://qaihub-public-assets.s3.us-west-2.amazonaws.com/qai-hub-models/models/mediapipe_face/releases/v0.68.0/mediapipe_face-onnx-float.zip

`node scripts/fetch-face-models.mjs` downloads that archive again, checks its SHA-256 and the
SHA-256 of every extracted file, and puts the files here. `--check` only verifies the installed
files.
