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
fn matrix_conversions() {
    for src in 2..=4 {
        let values = (1..=src * src).map(|i| format!("{i}.")).collect::<Vec<_>>().join(",");
        for dst in 2..=4 {
            let padding = match dst {
                2 => ",0.,0.",
                3 => ",0.",
                _ => "",
            };
            for col in 0..dst {
                let source = format!(
                    "void main(){{
                        mat{src} a=mat{src}({values});
                        mat{dst} b=mat{dst}(a);
                        gl_Position=vec4(b[{col}]{padding});
                    }}"
                );
                let shader = Shader::compile(Stage::Vertex, &source).unwrap();
                let mut m = machine::Machine::new(&shader);
                m.run(&mut 1000).unwrap();
                let mut expected = [0.; 4];
                for (row, value) in expected.iter_mut().enumerate().take(dst) {
                    if col < src && row < src {
                        *value = (col * src + row + 1) as f32;
                    } else if col == row {
                        *value = 1.;
                    }
                }
                assert_eq!(m.output(0), expected, "{source}");
            }
        }
    }
}

#[test]
fn indexed_vector_writes() {
    let shader = Shader::compile(
        Stage::Fragment,
        "precision mediump float;
        void main(){
            vec4 v=vec4(0.);
            for(int i=0;i<4;i++) v[i]=float(i);
            int j=int(v.z);
            if(v.y>0.) v[j]+=v.w;
            else v[j]=99.;
            gl_FragColor=v;
        }",
    )
    .unwrap();
    let mut m = machine::Machine::new(&shader);
    m.run(&mut 1000).unwrap();
    assert_eq!(m.output(0), [0., 1., 5., 3.]);
}

#[test]
fn indexed_matrix_writes() {
    let shader = Shader::compile(
        Stage::Vertex,
        "void main(){
            mat3 m=mat3(1.);
            m[1]=vec3(2.,3.,4.);
            int col=int(m[0].x);
            m[col].yx=m[1].xy;
            m[col][int(m[1].y)]*=2.;
            gl_Position=vec4(m[1],m[2].z);
        }",
    )
    .unwrap();
    let mut m = machine::Machine::new(&shader);
    m.run(&mut 1000).unwrap();
    assert_eq!(m.output(0), [3., 2., 8., 1.]);
}

#[test]
fn indexed_write_errors() {
    for body in [
        "vec2 v;v[2]=1.;",
        "vec2 v;v[1.]=1.;",
        "float x;x[0]=1.;",
        "mat3 m;m[0]=vec2(1.);",
        "mat2 m;m[1][2]=1.;",
        "mat2 m;m[1].xx=vec2(0.);",
        "const vec2 v=vec2(0.);v[1]=1.;",
    ] {
        let src = format!("void main(){{{body}}}");
        assert!(Shader::compile(Stage::Vertex, &src).is_err(), "{src}");
    }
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
        "mat3 x=mat3(mat2(1.),1.);",
        "mat4 x=mat4(1.,mat3(1.));",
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
