"""Create paired 300 DPI RGB proofs from this lab's validated sRGB fixture.

Input JPEGs must already contain sRGB samples. APP2 tagging is not a conversion.
No output is sent to a device. The originals are never modified.
"""
import argparse
import hashlib
import io
from pathlib import Path
import zipfile

from PIL import Image, ImageChops, ImageCms, JpegImagePlugin

# Accept only the vetted IEC61966-2.1 profile from the fixture, never an arbitrary
# document profile or a CMYK device profile. The profile stays outside the repo.
SRGB_SHA256 = "2b3aa1645779a9e634744faf9b01e9102b0c9b88fd6deced7934df86b949af7e"


def read_srgb(cdr):
    with zipfile.ZipFile(cdr) as archive:
        profiles = [entry for entry in archive.infolist()
                    if entry.filename.lower().startswith("color/profiles/rgb/")
                    and not entry.is_dir()]
        if len(profiles) != 1 or profiles[0].file_size != 3144:
            raise ValueError("unrecognized or ambiguous RGB profile")
        data = archive.read(profiles[0])
    if hashlib.sha256(data).hexdigest() != SRGB_SHA256:
        raise ValueError("unverified profile")
    profile = ImageCms.getOpenProfile(io.BytesIO(data))
    if profile.profile.xcolor_space != "RGB ":
        raise ValueError("expected an RGB profile")
    return data


def check_jpeg(image):
    if (image.format != "JPEG" or image.mode != "RGB"
            or image.info.get("dpi") != (300, 300)
            or JpegImagePlugin.get_sampling(image) != 0
            or image.info.get("progressive")):
        raise ValueError("expected baseline 300 DPI RGB 4:4:4")


def insert_icc(raw, data):
    if (not raw.startswith(b"\xff\xd8\xff\xe0\x00\x10JFIF\0") or not raw.endswith(b"\xff\xd9")
            or not 1 <= len(data) <= 65519):
        raise ValueError("invalid JFIF or ICC size")
    with Image.open(io.BytesIO(raw)) as image:
        check_jpeg(image)
        if any(name == "APP2" for name, _ in image.applist):
            raise ValueError("APP2 already present")
    payload = b"ICC_PROFILE\0\x01\x01" + data
    segment = b"\xff\xe2" + (len(payload) + 2).to_bytes(2, "big") + payload
    return raw[:20] + segment + raw[20:]


def verify_pair(raw, tagged, profile):
    if tagged[:20] + tagged[38 + len(profile):] != raw:
        raise ValueError("unexpected changes outside APP2")
    with Image.open(io.BytesIO(raw)) as a, Image.open(io.BytesIO(tagged)) as b:
        check_jpeg(a)
        check_jpeg(b)
        if (b.info.get("icc_profile") != profile or a.size != b.size
                or a.quantization != b.quantization
                or ImageChops.difference(a, b).getbbox() is not None):
            raise ValueError("profile or decoded pixels differ")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cdr", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("sources", nargs="+", type=Path)
    args = parser.parse_args()
    profile = read_srgb(args.cdr)
    args.output.mkdir(mode=0o700)
    for index, source in enumerate(args.sources, 1):
        raw = source.read_bytes()
        tagged = insert_icc(raw, profile)
        verify_pair(raw, tagged, profile)
        for label, blob in (("RGB", raw), ("sRGB-ICC", tagged)):
            path = args.output / f"{index:02}-{label}.jpg"
            with path.open("xb") as file:
                file.write(blob)
            print(source, path, hashlib.sha256(blob).hexdigest())


if __name__ == "__main__":
    main()
