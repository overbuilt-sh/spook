#![cfg(feature = "webgl")]
mod common;
use common::Page;

#[test]
fn webgl_copy() {
    let mut page = Page::new("<canvas width=3 height=2></canvas>", &[]);
    let result = page.run(
        "const gl=document.querySelector('canvas').getContext('webgl');
    gl.clearColor(0,1,0,1);gl.clear(gl.COLOR_BUFFER_BIT);
    const t=gl.createTexture();gl.bindTexture(gl.TEXTURE_2D,t);
    gl.copyTexImage2D(gl.TEXTURE_2D,0,gl.RGBA,0,0,2,2,0);
    gl.texSubImage2D(gl.TEXTURE_2D,0,1,0,gl.RGBA,gl.UNSIGNED_BYTE,new ImageData(1,1));
    gl.bindFramebuffer(gl.FRAMEBUFFER,gl.createFramebuffer());
    gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,t,0);
    const bytes=new Uint8Array(8);gl.readPixels(0,0,2,1,gl.RGBA,gl.UNSIGNED_BYTE,bytes);
    console.log(gl.getError(),bytes.join());",
    );
    assert_eq!(result, "0 0,255,0,255,0,0,0,0");
}

#[test]
fn webgl_texture() {
    let mut page = Page::new("<canvas width=4 height=2></canvas>", &[]);
    let result=page.run("const c=document.querySelector('canvas'),gl=c.getContext('webgl');
    const src=document.createElement('canvas');src.width=1;src.height=2;
    const ctx=src.getContext('2d');ctx.fillStyle='red';ctx.fillRect(0,0,1,1);
    ctx.fillStyle='blue';ctx.fillRect(0,1,1,1);
    const texture=gl.createTexture();gl.bindTexture(gl.TEXTURE_2D,texture);
    gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL,true);
    gl.texImage2D(gl.TEXTURE_2D,0,gl.RGB,gl.RGB,gl.UNSIGNED_BYTE,src);
    gl.bindFramebuffer(gl.FRAMEBUFFER,gl.createFramebuffer());
    gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,texture,0);
    gl.bindRenderbuffer(gl.RENDERBUFFER,gl.createRenderbuffer());
    gl.renderbufferStorage(gl.RENDERBUFFER,gl.DEPTH_STENCIL,1,2);
    gl.framebufferRenderbuffer(gl.FRAMEBUFFER,gl.DEPTH_STENCIL_ATTACHMENT,gl.RENDERBUFFER,gl.getParameter(gl.RENDERBUFFER_BINDING));
    const bytes=new Uint8Array(8);gl.readPixels(0,0,1,2,gl.RGBA,gl.UNSIGNED_BYTE,bytes);
    console.log(gl.checkFramebufferStatus(gl.FRAMEBUFFER)===gl.FRAMEBUFFER_COMPLETE,gl.getError(),bytes.join());");
    assert_eq!(result, "true 0 0,0,255,255,255,0,0,255");
}

#[test]
fn shader_triangle() {
    let mut page = Page::new("<canvas width=8 height=8></canvas>", &[]);
    let result = page.run(
        r#"const c=document.querySelector('canvas'),gl=c.getContext('webgl');
    const p=gl.createProgram();
    function shader(stage,source){
        const s=gl.createShader(stage);gl.shaderSource(s,source);gl.compileShader(s);
        if(!gl.getShaderParameter(s,gl.COMPILE_STATUS)) throw Error(gl.getShaderInfoLog(s));
        gl.attachShader(p,s);
    }
    shader(gl.VERTEX_SHADER,"attribute vec2 xy;void main(){gl_Position=vec4(xy,0.,1.);}");
    shader(gl.FRAGMENT_SHADER,"precision highp float;uniform vec4 tint;void main(){gl_FragColor=tint;}");
    gl.linkProgram(p);gl.useProgram(p);
    gl.uniform4f(gl.getUniformLocation(p,"tint"),0,1,0,1);
    gl.bindBuffer(gl.ARRAY_BUFFER,gl.createBuffer());
    gl.bufferData(gl.ARRAY_BUFFER,new Float32Array([-1,-1,1,-1,0,1]),gl.STATIC_DRAW);
    const i=gl.getAttribLocation(p,"xy");gl.enableVertexAttribArray(i);
    gl.vertexAttribPointer(i,2,gl.FLOAT,false,0,0);gl.drawArrays(gl.TRIANGLES,0,3);
    const d=document.createElement('canvas').getContext('2d');d.drawImage(c,0,0);
    console.log(gl.getError(),d.getImageData(0,0,1,1).data.join(),d.getImageData(0,7,1,1).data.join());"#,
    );
    assert_eq!(result, "0 0,0,0,0 0,255,0,255");
}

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
