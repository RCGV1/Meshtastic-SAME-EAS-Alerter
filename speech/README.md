# Experimental offline weather transcription

Run `speech/transcribe` with one mono signed 16-bit little-endian PCM recording on standard input. Close input to finish. Standard output contains lowercase text, with numbers spelled out. SAME_RATE defaults to 48000 Hz. Set SAME_MODEL to small (default) or medium. Long recordings are split near low-energy points every 15–20 seconds. No tone detection or removal is included.

The launcher expects a local .venv and models directory next to it. To relocate, set SAME_PYTHON to the absolute path to the Python interpreter with torch, torchaudio, scipy and numpy installed and SAME_MODELS to the directory containing lm.json and the selected .pth checkpoint. No downloads at inference. Keep radio.py beside the launcher.

Trained and evaluated only on synthetic speech. This can invent hazards, omit cancellations and change times and locations. Use for experimental display only. Keep alert decisions independent of the text.
