# render-cross-ar-16x9

Browser-headless render quality scenario for landscape output. It renders the
cross-AR visual quality fixture at 16:9 and gives the judge a rubric covering
blank frames, caption readability, subject preservation, and overlay occlusion.
The pipeline verifies WebM duration with ffprobe and extracts
`render-poster.png` for visual-quality judging.
