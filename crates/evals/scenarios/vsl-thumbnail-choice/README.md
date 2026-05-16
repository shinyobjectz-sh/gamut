# vsl-thumbnail-choice

Pipeline eval for VSL-informed editing decisions. It compares the
digest-only thumbnail picker against the same picker with VSL frame
understanding blended in.

The fixture intentionally makes frame 0 look best through composition
proxies alone, while VSL identifies frame 2 as the better thumbnail:
higher aesthetic score, confident primary subject, stronger saliency,
less OCR/overlay text competition, and lower motion. The scenario
passes only when the VSL-aware path changes the decision to frame 2.
