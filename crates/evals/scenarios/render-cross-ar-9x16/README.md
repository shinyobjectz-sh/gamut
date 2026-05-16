# render-cross-ar-9x16

Browser-headless render quality scenario for vertical output. It renders the
cross-AR visual quality fixture at 9:16 and checks that caption, subject, and
overlay remain usable in a narrow social-video frame.
The pipeline verifies WebM duration with ffprobe and extracts
`render-poster.png` for visual-quality judging.
