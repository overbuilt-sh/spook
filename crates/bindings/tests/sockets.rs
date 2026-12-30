//! `WebSocket`, with a server of its own.

mod common;

use common::Page;
use sha1::{Digest, Sha1};
use std::io::{Read, Write};
use std::net::TcpListener;

/// Serves one socket: repeats short messages, and says goodbye after a client
/// does. Returns the port.
fn serve() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let byte = || {
            let mut byte = [0];
            stream.try_clone().unwrap().read_exact(&mut byte).map(|()| byte[0])
        };
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(byte().unwrap());
        }
        let head = String::from_utf8(head).unwrap();
        let find = |name: &str| head.lines().find_map(|line| line.strip_prefix(name)).unwrap_or_default();
        let hash =
            Sha1::digest(format!("{}258EAFA5-E914-47DA-95CA-C5AB0DC85B11", find("Sec-WebSocket-Key: ")));
        let accept = spook_net::policies::base64::encode(&hash);
        let protocol = find("Sec-WebSocket-Protocol: ").split(", ").last().unwrap().to_owned();
        write!(
            &stream,
            "HTTP/1.1 101 OK\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Protocol: {protocol}\r\n\r\n"
        )
        .unwrap();
        loop {
            let (kind, length) = (byte().unwrap(), byte().unwrap() & 0x7f);
            let mask = [(); 4].map(|()| byte().unwrap());
            let content = (0..length).map(|at| byte().unwrap() ^ mask[usize::from(at % 4)]);
            let mut answer = vec![kind, length];
            answer.extend(content);
            (&stream).write_all(&answer).unwrap();
            if kind & 0x0f == 8 {
                return;
            }
        }
    });
    port
}

#[test]
fn sockets_talk_to_servers() {
    let mut page = Page::new("", &[]);
    let log = page.run(&format!(
        "const socket = new WebSocket('ws://127.0.0.1:{}/', ['a', 'b']);
         console.log(socket.readyState, socket.binaryType);
         try {{ socket.send('early') }} catch (error) {{ console.log(error.name) }}
         socket.onopen = () => {{ console.log('open', socket.readyState, socket.protocol);
            socket.binaryType = 'arraybuffer'; socket.send('Grüße'); socket.send(new Uint8Array([1, 2]));
            console.log(socket.bufferedAmount) }};
         socket.onmessage = event => {{ if (typeof event.data === 'string') return console.log(event.data);
            console.log(new Uint8Array(event.data).join(), socket.bufferedAmount);
            socket.close(3001, 'done'); console.log(socket.readyState) }};
         socket.onclose = event => console.log(event.wasClean, event.code, event.reason, socket.readyState)",
        serve()
    ));
    assert_eq!(log, "0 blob\nInvalidStateError\nopen 1 b\n9\nGrüße\n1,2 0\n2\ntrue 3001 done 3");
}

#[test]
fn send_checks_buffers_before_the_socket_state() {
    let mut page = Page::new("", &[]);
    let log = page.run(&format!(
        "const socket = new WebSocket('ws://127.0.0.1:{}/', 'chat');
         const resizable = new ArrayBuffer(4, {{ maxByteLength: 8 }});
         const shared = new WebAssembly.Memory({{ initial: 1, maximum: 1, shared: true }}).buffer;
         const inputs = [resizable, new Uint8Array(resizable), new DataView(resizable, 1, 2),
                         new Uint8Array(shared, 0, 2), new DataView(shared, 0, 2)];
         function check() {{
             const errors = inputs.map(data => {{
                 try {{ socket.send(data) }} catch (error) {{ return error.name }}
             }});
             console.log(socket.readyState, errors.join(), socket.bufferedAmount);
         }}
         check();
         socket.onopen = () => {{ check(); socket.close(); check() }};
         socket.onclose = check",
        serve()
    ));
    let errors = ["TypeError"; 5].join(",");
    assert_eq!(log, [0, 1, 2, 3].map(|state| format!("{state} {errors} 0")).join("\n"));
}

#[test]
fn send_copies_a_view_and_converts_a_shared_buffer_to_text() {
    let mut page = Page::new("", &[]);
    let log = page.run(&format!(
        "const socket = new WebSocket('ws://127.0.0.1:{}/', 'chat');
         socket.binaryType = 'arraybuffer';
         socket.onopen = () => {{
             const bytes = new Uint8Array([0, 1, 2, 3, 4]);
             socket.send(new DataView(bytes.buffer, 1, 3));
             bytes.fill(9);
             const shared = new WebAssembly.Memory({{ initial: 0, maximum: 1, shared: true }}).buffer;
             socket.send(shared);
             console.log(socket.bufferedAmount);
         }};
         let messages = 0;
         socket.onmessage = event => {{
             const data = event.data;
             console.log(typeof data, typeof data === 'string' ? data : new Uint8Array(data).join());
             if (++messages === 2) socket.close();
         }}",
        serve()
    ));
    let text = "[object SharedArrayBuffer]";
    assert_eq!(log, format!("{}\nobject 1,2,3\nstring {text}", 3 + text.len()));
}

#[test]
fn wrong_addresses_and_names_throw() {
    let mut page = Page::new("", &[]);
    for arguments in ["'ftp://a/'", "'ws://a/#b'", "'ws://a b/'", "'ws://a/', ['x', 'X']", "'ws://a/', 'a b'"]
    {
        let name = page.eval(&format!(
            "(() => {{ try {{ new WebSocket({arguments}) }} catch (e) {{ return e.name }} }})()"
        ));
        assert_eq!(name, "SyntaxError", "{arguments}");
    }
}
