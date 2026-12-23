import pathlib
import subprocess
import sys

SUFFIXES = {
    ".ckpt", ".flac", ".h5", ".keras", ".mp3", ".npy", ".npz", ".ogg", ".onnx", ".opus",
    ".pb", ".pt", ".pth", ".safetensors", ".tflite", ".wav",
}
MAGIC = (
    (4, b"TFL3", "a TensorFlow Lite model"),
    (0, b"RIFF", "a RIFF file"),
    (0, b"fLaC", "a FLAC file"),
    (0, b"OggS", "an Ogg file"),
    (0, b"\x89HDF", "an HDF5 file"),
    (0, b"\x93NUMPY", "a NumPy array"),
)


def problem(path):
    if path.suffix.lower() in SUFFIXES:
        return f"has the suffix {path.suffix}"
    if path.is_symlink() or not path.is_file():
        return None
    with path.open("rb") as handle:
        head = handle.read(16)
    for offset, magic, name in MAGIC:
        if head[offset : offset + len(magic)] == magic:
            return f"is {name}"
    return None


def main():
    root = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else ".")
    listed = subprocess.run(
        ["git", "-C", str(root), "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
        check=True, stdout=subprocess.PIPE,
    ).stdout
    names = [name.decode() for name in listed.split(b"\0") if name]
    found = [(name, why) for name in names if (why := problem(root / name))]
    for name, why in found:
        print(f"check-model-files: {name} {why}; model weights and audio stay out of Git", file=sys.stderr)
    if found or not names:
        sys.exit(1)
    print(f"{len(names)} files, no model weights or audio")


if __name__ == "__main__":
    main()
