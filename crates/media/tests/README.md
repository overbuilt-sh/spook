# Films for the tests

All of them were made for this with FFmpeg, and show nothing but black and white.

```sh
flash() {
  ffmpeg -f lavfi -i "color=black:s=64x48:r=25:d=2,drawbox=c=white:t=fill:enable='between(t,1,1.19)'" \
    -f lavfi -i "aevalsrc='if(between(t,1,1.2),sin(2*PI*440*t)/2,0)':s=48000:d=2" "$@"
}
flash -c:v libvpx-vp9 -g 20 -c:a libopus -b:a 32k flash-vp9-opus.webm
flash -c:v libvpx -g 20 -c:a libvorbis flash-vp8-vorbis.webm
```
