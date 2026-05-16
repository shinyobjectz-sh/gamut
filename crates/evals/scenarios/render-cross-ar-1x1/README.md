# render-cross-ar-1x1

Browser-headless render quality scenario for square output. It renders the
cross-AR visual quality fixture at 1:1 and checks that the same composition
remains readable and unoccluded in a square frame.
The pipeline verifies WebM duration with ffprobe and extracts
`render-poster.png` for visual-quality judging.
