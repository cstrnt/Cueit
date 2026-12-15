"""Local inference adapted from ETH DISCO CUE-DETR cue_points.py (MIT).

Original: https://github.com/ETH-DISCO/cue-detr/blob/d0462856ed2f59a1fb65267cfbe87340a65ad1bb/cue_points.py
See LICENSE alongside this file.
"""
import argparse
import hashlib
import json
import os
import sys
from pathlib import Path

os.environ["HF_HUB_OFFLINE"] = "1"
os.environ["TRANSFORMERS_OFFLINE"] = "1"
os.environ["HF_HUB_DISABLE_TELEMETRY"] = "1"
os.environ["DO_NOT_TRACK"] = "1"


def deny_network(event, _args):
    if event in {
        "socket.connect", "socket.bind", "socket.sendto", "socket.sendmsg",
        "socket.getaddrinfo", "socket.gethostbyname", "socket.gethostbyaddr",
    }:
        raise PermissionError("CUE-DETR suggestions do not use the network.")


# Guard normal Python networking in addition to Hugging Face's offline flags.
# This is not a sandbox for an untrusted interpreter or native dependencies.
sys.addaudithook(deny_network)

PINNED_ASSETS = {
    "model/config.json": "f83ea58534fb101f52f4cd6ca35a6daa978c8414e629f8483f2665f02f574077",
    "model/model.safetensors": "195b80f5c94e4b424b417a7c04e0aac238082c584ddcb65d01be8a97c69cadd3",
    "processor/preprocessor_config.json": "0673fea2a6d3cf92cdbab3c7426c0ecdf8a4729a2a4d5199033dcd66a2b8759b",
}

def verify_assets(root):
    for name, digest in PINNED_ASSETS.items():
        path = root / name
        if not path.is_file():
            raise ValueError(f"Missing local CUE-DETR asset: {name}. See the setup instructions.")
        if path.stat().st_size > 200 * 1024 * 1024:
            raise ValueError(f"Unexpected size for CUE-DETR asset: {name}.")
        with path.open("rb") as f:
            if hashlib.file_digest(f, "sha256").hexdigest() != digest:
                raise ValueError(f"Checksum mismatch for CUE-DETR asset: {name}.")

def predict(audio, assets):
    verify_assets(assets)

    import librosa
    from matplotlib import cm
    import numpy as np
    from PIL import Image
    from scipy.signal import find_peaks
    import torch
    from transformers import DetrConfig, DetrForObjectDetection, DetrImageProcessor


    torch.set_num_threads(4)
    torch.set_num_interop_threads(1)
    processor = DetrImageProcessor.from_pretrained(assets / "processor", local_files_only=True)
    config = DetrConfig.from_pretrained(assets / "model", local_files_only=True)
    # Force architecture-only backbone initialization. The pinned checkpoint
    # supplies the complete weights; timm must not fetch a generic backbone.
    config.use_pretrained_backbone = False
    model, info = DetrForObjectDetection.from_pretrained(
        assets / "model", config=config, local_files_only=True, trust_remote_code=False,
        use_safetensors=True, output_loading_info=True,
    )
    if info["missing_keys"] or info["mismatched_keys"] or info["error_msgs"]:
        raise ValueError("The pinned CUE-DETR checkpoint did not load completely.")
    model.eval()
    y, sr = librosa.load(audio, sr=22050, duration=901)
    duration = len(y) / sr
    if not 1 <= duration <= 900:
        raise ValueError("Try an audio track between 1 second and 15 minutes.")
    m = librosa.feature.melspectrogram(y=y, sr=22050, n_fft=2048)
    arr = librosa.power_to_db(m, ref=np.max)[::-1]
    sm = cm.ScalarMappable(cmap="viridis")
    sm.set_clim(arr.min(), arr.max())
    rgba = np.require(sm.to_rgba(arr, bytes=True), requirements="C")
    im = Image.frombuffer("RGBA", (rgba.shape[1], rgba.shape[0]), rgba, "raw", "RGBA", 0, 1)
    image = np.array(im)[:, :, :3]
    width = image.shape[1]
    windows = int(np.floor((width + 266) / (355 * 0.25)))
    rows = []
    batch = 4
    with torch.inference_mode():
        for batch_start in range(0, windows, batch):
            images, borders = [], []
            for i in range(batch_start, min(windows, batch_start + batch)):
                left = int(np.floor(i * 355 * 0.25)) - 266
                right = left + 355
                borders.append(left)
                segment = image[:, max(left, 0):right]
                if left < 0:
                    segment = np.pad(segment, ((0, 0), (-left, 0), (0, 0)), mode="linear_ramp")
                elif right > width:
                    segment = np.pad(segment, ((0, 0), (0, right - width), (0, 0)), mode="linear_ramp")
                images.append(segment)
            pixels = processor.preprocess(images, do_resize=False, return_tensors="pt")["pixel_values"]
            detections = processor.post_process_object_detection(model(pixels), 0, [(128, 355)] * len(images))
            for detection, left in zip(detections, borders):
                x = (detection["boxes"][:, 0] + detection["boxes"][:, 2]) // 2 + left
                rows.extend(zip(x.long().tolist(), detection["scores"].tolist()))
    if not rows:
        return []
    rows.sort()
    scores = np.array([s for _, s in rows])
    score_range = scores.max() - scores.min()
    if not np.isfinite(score_range) or score_range <= 0:
        return []
    relative = (scores - scores.min()) / score_range
    frames = np.array([position for position, _ in rows])
    # Author defaults: relative prominence is within one recording; it is not
    # a probability. scipy distance=16 separates sorted prediction rows, not bars.
    selected, _ = find_peaks(relative, height=0.90, distance=16)
    return [
        {"seconds": seconds, "score": float(relative[index])}
        for index in selected
        if 0 <= (seconds := float(librosa.frames_to_time(frames[index]))) < duration
    ]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--audio", type=Path, required=True)
    parser.add_argument("--assets", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        result = {"suggestions": predict(args.audio, args.assets)}
    except ModuleNotFoundError as e:
        result = {"error": f"Missing Python dependency: {e.name}. See the CUE-DETR setup instructions."}
    except (OSError, ValueError, RuntimeError) as e:
        result = {"error": str(e)[:400]}
    args.output.write_text(json.dumps(result, allow_nan=False), encoding="utf-8")


if __name__ == "__main__":
    main()
