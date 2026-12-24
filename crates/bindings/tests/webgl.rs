#![cfg(feature = "webgl")]
mod common;
use common::Page;

#[test]
fn webgl_canvas() {
    let mut page = Page::new("<canvas width=4 height=3></canvas>", &[]);
    let result=page.run("const c=document.querySelector('canvas'),gl=c.getContext('webgl');
    gl.clearColor(1,0,0,1);gl.clear(gl.COLOR_BUFFER_BIT);
    const bytes=new Uint8Array(4);gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,bytes);
    const d=document.createElement('canvas').getContext('2d');d.drawImage(c,0,0);
    console.log(gl.canvas===c,c.getContext('2d')===null,gl.getError(),bytes.join(),d.getImageData(0,0,1,1).data.join(),c.toDataURL().startsWith('data:image/png;base64,'));");
    assert_eq!(result, "true true 0 255,0,0,255 255,0,0,255 true");
}
