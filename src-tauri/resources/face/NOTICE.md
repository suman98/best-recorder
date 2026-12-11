# Face and hand tracking models

These files let MyEasyRecorder track faces and hands locally, on every platform, with no network
access:

| File | Model | Input → output |
| --- | --- | --- |
| `face_detector.onnx` + `.data` | MediaPipe BlazeFace (back-camera, full range) | 256×256 RGB → 896 anchors (box + 6 keypoints), scores |
| `face_landmark_detector.onnx` + `.data` | MediaPipe Face Mesh | 192×192 RGB face crop → 468 3D landmarks, face score |
| `hand_detector.onnx` + `.data` | MediaPipe palm detection (BlazePalm) | 256×256 RGB → 2944 anchors (box + 7 keypoints), scores |
| `hand_landmark_detector.onnx` + `.data` | MediaPipe hand landmarks | 256×256 RGB hand crop → 21 3D landmarks, hand score, handedness |

Origin: Google MediaPipe models, licensed under the Apache License 2.0
(https://www.apache.org/licenses/LICENSE-2.0). The ONNX files come from Qualcomm AI Hub's exports
of "MediaPipe-Face-Detection" and "MediaPipe-Hand-Detection", release v0.68.0:

https://qaihub-public-assets.s3.us-west-2.amazonaws.com/qai-hub-models/models/mediapipe_face/releases/v0.68.0/mediapipe_face-onnx-float.zip
https://qaihub-public-assets.s3.us-west-2.amazonaws.com/qai-hub-models/models/mediapipe_hand/releases/v0.68.0/mediapipe_hand-onnx-float.zip

`node scripts/fetch-face-models.mjs` downloads those archives again, checks their SHA-256 and the
SHA-256 of every extracted file, and puts the files here. `--check` only verifies the installed
files.
