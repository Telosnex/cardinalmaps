"""The speech step: what a phone's speech synthesis downloads, for each language.

A speech release is `speech/DATE/`, holding, for each language LANG (its ISO 639-3 code, as the
geocoder's categorical models are named):

- `LANG/model.gguf`, the text-to-speech model, as `crates/speech` packs it;
- `LANG/tokenizer.json`, the model's tokenizer;
- `LANG/voices/VOICE.safetensors`, one or more voices for it;
- `LANG/encoder.gguf`, optionally, the encoder that makes a voice from a recording. A phone
  downloads it only when its user first adds a voice of their own.
- Optionally `eng/enhanced/{model.gguf,tokenizer.json}`, listed together under `enhanced`,
  sharing the English voices and encoder.

`release.json` is the manifest a phone reads: `languages` maps each LANG to its `model`,
`tokenizer`, `voices` (a list, by file name) and, if it has one, `encoder`, each
`{"file", "bytes", "sha256"}` with `file` under the release. From it a phone tells whether
there's a model for the device's language and what downloading it takes, in one request after
`latest.json`, and it checks each file against the SHA-256 there. Each file also goes up as a
single `PUT`, so it carries `x-amz-meta-sha256` as the geocoder's models do.

Every file, the tokenizer's JSON included, goes up as it is, as `application/octet-stream` and
not gzipped: a phone downloads them all in the background and checks the bytes it got against
the SHA-256s, so the stored bytes must be the file's.

The input is a directory laid out as the release is: one directory per language, named by its
code, holding exactly those files. A phone downloads only its own language's.
"""

import re
import sys
from pathlib import Path

from .common import CACHE_RELEASE_MARKER, OCTET_STREAM, PublishError, Upload, publisher_commit, release_prefix, sha256_file
from .release import finish_release

LANGUAGE = re.compile(r"^[a-z]{3}$")
MODEL_FILE = "model.gguf"
TOKENIZER_FILE = "tokenizer.json"
ENCODER_FILE = "encoder.gguf"
VOICES_DIR = "voices"
VOICE_NAME = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_-]*\.safetensors$")


def _file(path: Path) -> Path:
    if not path.is_file():
        raise PublishError(f"no {path.name} at {path}")
    if path.stat().st_size == 0:
        raise PublishError(f"{path} is empty")
    return path


def language_files(languages: Path):
    """`(language, role, key under the release, local path)` for every file: each language's
    model, its tokenizer, its encoder if it has one, then its voices by name, the languages by
    code. `role` is `model`, `tokenizer`, `encoder` or `voice`, with `enhanced.` before the optional model and tokenizer."""
    if not languages.is_dir():
        raise PublishError(f"no languages directory at {languages}")
    files = []
    for directory in sorted(languages.iterdir()):
        if not directory.is_dir() or not LANGUAGE.match(directory.name):
            raise PublishError(
                f"{directory} isn't a language: --languages holds only directories named by "
                "an ISO 639-3 code, such as eng"
            )
        language = directory.name
        names = {path.name for path in directory.iterdir()}
        wanted = {MODEL_FILE, TOKENIZER_FILE, VOICES_DIR}
        missing = sorted(wanted - names)
        optional = {ENCODER_FILE}
        if language == "eng":
            optional.add("enhanced")
        extra = sorted(names - wanted - optional)
        if missing or extra:
            raise PublishError(
                f"{directory} must hold {MODEL_FILE}, {TOKENIZER_FILE} and {VOICES_DIR}/, and may hold "
                f"{', '.join(sorted(optional))}, only"
                + (f"; it lacks {', '.join(missing)}" if missing else "")
                + (f"; it also has {', '.join(extra)}" if extra else "")
            )
        voices_dir = directory / VOICES_DIR
        if not voices_dir.is_dir():
            raise PublishError(f"{voices_dir} isn't a directory of voices")
        voices = sorted(voices_dir.iterdir())
        for voice in voices:
            if not VOICE_NAME.match(voice.name):
                raise PublishError(f"{voice} isn't a voice: {VOICES_DIR}/ holds only NAME.safetensors files")
            _file(voice)
        if not voices:
            raise PublishError(f"{voices_dir} holds no voices; a language needs one at least")
        files.append((language, "model", f"{language}/{MODEL_FILE}", _file(directory / MODEL_FILE)))
        files.append((language, "tokenizer", f"{language}/{TOKENIZER_FILE}", _file(directory / TOKENIZER_FILE)))
        if ENCODER_FILE in names:
            files.append((language, "encoder", f"{language}/{ENCODER_FILE}", _file(directory / ENCODER_FILE)))
        if "enhanced" in names:
            enhanced = directory / "enhanced"
            if not enhanced.is_dir() or {p.name for p in enhanced.iterdir()} != {MODEL_FILE, TOKENIZER_FILE}:
                raise PublishError(f"{enhanced} must hold exactly {MODEL_FILE} and {TOKENIZER_FILE}")
            for role, name in (("model", MODEL_FILE), ("tokenizer", TOKENIZER_FILE)):
                files.append((language, f"enhanced.{role}", f"{language}/enhanced/{name}", _file(enhanced / name)))
        files.extend((language, "voice", f"{language}/{VOICES_DIR}/{voice.name}", voice) for voice in voices)
    if not files:
        raise PublishError(f"{languages} holds no languages")
    return files


def run(publisher, languages: Path, date: str, source: str | None, build_commit: str | None):
    prefix = release_prefix("speech", date)
    files = language_files(languages)

    existing = publisher.get_json(prefix + "release.json")
    if existing:
        print(f"speech {date} is published already; checking it matches, uploading nothing", file=sys.stderr)
        publisher = publisher.checking()
    remote = publisher.remote(prefix)

    uploads = []
    for _, _, name, path in files:
        print(f"hashing {path}", file=sys.stderr)
        # The tokenizer too: its JSON goes up as it is, not gzipped, so a phone downloads the
        # bytes the SHA-256 is of.
        uploads.append(Upload(
            key=prefix + name, body=None, path=path, size=path.stat().st_size, sha256=sha256_file(path),
            content_type=OCTET_STREAM,
        ))
    # Single PUTs (each read whole on a worker), so every file carries x-amz-meta-sha256.
    progress = publisher.sync(iter(uploads), remote, f"speech {date}", len(uploads),
                              sum(upload.size for upload in uploads))

    manifest = {}
    for (language, role, name, _), upload in zip(files, uploads):
        entry = {"file": name, "bytes": upload.size, "sha256": upload.sha256}
        files_of = manifest.setdefault(language, {"voices": []})
        if role.startswith("enhanced."):
            files_of.setdefault("enhanced", {})[role.removeprefix("enhanced.")] = entry
        elif role == "voice":
            files_of["voices"].append(entry)
        else:
            files_of[role] = entry
    release = {
        "kind": "speech",
        "date": date,
        "source": source,
        "build_commit": build_commit,
        "publisher_commit": publisher_commit(),
        "languages": manifest,
    }
    finish_release(
        publisher, prefix, release, existing, {upload.key for upload in uploads}, remote, CACHE_RELEASE_MARKER,
        changed=progress.uploaded,
    )
    return release
