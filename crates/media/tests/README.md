# Films for the tests

All of them were made for this with FFmpeg, and show nothing but black, gray and white.

```sh
flash() {
  ffmpeg -f lavfi -i "color=black:s=64x48:r=25:d=2,drawbox=c=white:t=fill:enable='between(t,1,1.19)'" \
    -f lavfi -i "aevalsrc='if(between(t,1,1.2),sin(2*PI*440*t)/2,0)':s=48000:d=2" "$@"
}
flash -c:v libvpx-vp9 -g 20 -c:a libopus -b:a 32k flash-vp9-opus.webm
flash -c:v libvpx -g 20 -c:a libvorbis flash-vp8-vorbis.webm
flash -c:v libaom-av1 -cpu-used 6 -g 20 -pix_fmt yuv420p -c:a libopus -b:a 32k flash-av1-opus.mp4
flash -c:v libx264 -g 20 -bf 3 -pix_fmt yuv420p -c:a aac -b:a 32k flash-h264-aac.mp4
ffmpeg -f lavfi -i "color=black:s=64x48:r=25:d=1,format=yuv420p,geq=lum='16+N*8':cb=128:cr=128" \
  -c:v libx264 -g 13 -bf 3 -b_strategy 0 -qp 10 brighter-h264.mp4
ffmpeg -f lavfi -i "sine=440:r=48000:d=0.5,volume=4,pan=5.1|FL=c0" -c:a aac -b:a 64k left-of-six-aac.mp4

beep() {
  ffmpeg -f lavfi -i "aevalsrc='if(between(t,1,1.2),sin(2*PI*440*t)/2,0)':s=48000:d=2" -map_metadata -1 "$@"
}
beep -c:a libmp3lame -b:a 32k -write_xing 0 -id3v2_version 0 beep-steady.mp3
beep -c:a libmp3lame -q:a 9 -id3v2_version 0 beep-uneven.mp3
beep -c:a libmp3lame -b:a 32k beep-mp3.mp4
beep -c:a libopus -b:a 32k -fflags +bitexact -flags:a +bitexact -page_duration 100000 beep-opus.ogg
# The sound of the film above, as it is.
ffmpeg -i flash-vp8-vorbis.webm -vn -c copy -map_metadata -1 -fflags +bitexact -page_duration 100000 beep-vorbis.ogg
```
