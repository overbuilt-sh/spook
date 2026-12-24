use super::*;

#[test]
fn preprocessor() {
    let src = "#version 100
        #ifdef GL_ES
        precision highp float;
        #endif
        #define SCALE(x,y) ((x)*(y))
        #define K 0.25
        #if __VERSION__ == 100
        void main(){gl_FragColor=vec4(SCALE(vec3(1.,2.,3.),K),1.);}
        #else
        #error wrong version
        #endif";
    let shader = Shader::compile(Stage::Fragment, src).unwrap();
    let mut m = machine::Machine::new(&shader);
    m.run(&mut 1000).unwrap();
    assert_eq!(m.output(0), [0.25, 0.5, 0.75, 1.]);
    assert!(Shader::compile(Stage::Fragment, "#define A A A\nA").is_err());
}

#[test]
fn optics() {
    let shader = Shader::compile(
        Stage::Fragment,
        "precision mediump float;
        void main(){
            vec3 i=vec3(0.,0.,-1.);
            vec3 n=faceforward(-i,i,-i);
            gl_FragColor=vec4(refract(i,n,0.75),1.);
        }",
    )
    .unwrap();
    let mut m = machine::Machine::new(&shader);
    m.run(&mut 1000).unwrap();
    assert_eq!(m.output(0), [0., 0., -1., 1.]);
}

#[test]
fn branches_and_calls() {
    let src = "precision highp float;
        float choose(float x) {
            if (x < 0.) return 0.;
            return sqrt(x);
        }
        float sum(vec4 v) {
            float s=0.;
            for(int i=0;i<4;i++){
                if(i==1) continue;
                if(i==3) break;
                s+=choose(v[i]);
            }
            return s;
        }
        void main(){
            gl_FragColor=vec4(sum(vec4(-1.,4.,9.,16.)));
        }";
    let shader = Shader::compile(Stage::Fragment, src).unwrap();
    let mut m = machine::Machine::new(&shader);
    m.run(&mut 10000).unwrap();
    assert_eq!(m.output(0), [3.; 4]);
}

#[test]
fn diagnostics() {
    for body in [
        "gl_FragColor=1.;",
        "float x=1;",
        "if(1.) discard;",
        "vec2 v;v.xx=vec2(0.);",
        "for(int i=0;i<1;--i){}",
        "vec2 v;float x=v[2];",
        "gl_FragColor=vec4(0.).xxxxx;",
    ] {
        let src = format!("precision highp float;\nvoid main(){{\n{body}\n}}");
        let Err(log) = Shader::compile(Stage::Fragment, &src) else {
            panic!("{src}");
        };
        assert!(log.contains("0:3:"), "{log}");
    }
    let deep = format!("void main(){{gl_Position={}vec4(1.);}}", "- ".repeat(5000));
    assert!(Shader::compile(Stage::Vertex, &deep).is_err());
}
