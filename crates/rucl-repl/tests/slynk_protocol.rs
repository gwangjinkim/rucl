//! TDD Integration Tests for Milestone 2.3:
//! Slynk & Swank wire framing (`06x`), `connection-info`, `compile-string-for-emacs`,
//! `autodoc`, `xref`, `find-definitions-for-emacs`, `simple-completions`, `listener-eval`,
//! live suspended `:debug` / `:debug-activate` / `backtrace` / `frame-locals-and-catch-tags` /
//! `eval-string-in-frame` / `invoke-nth-restart-for-emacs` / `:debug-return`, and Slynk Inspector.

use rucl_repl::slynk::{
    SlynkChannel, read_slynk_packet, serve_slynk_channel, write_slynk_packet,
};
use rucl_vm::Vm;
use std::collections::VecDeque;
use std::io::{self, BufReader, Read, Write};
use std::sync::mpsc;
use std::thread;

struct ChanReader {
    rx: mpsc::Receiver<Vec<u8>>,
    buf: VecDeque<u8>,
}

impl Read for ChanReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.buf.is_empty() {
            match self.rx.recv() {
                Ok(chunk) => self.buf.extend(chunk),
                Err(_) => return Ok(0),
            }
        }
        let mut count = 0;
        while count < out.len() {
            let Some(b) = self.buf.pop_front() else {
                break;
            };
            out[count] = b;
            count += 1;
        }
        Ok(count)
    }
}

struct ChanWriter {
    tx: mpsc::Sender<Vec<u8>>,
}

impl Write for ChanWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tx
            .send(buf.to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn spawn_slynk_pair() -> (ChanWriter, BufReader<ChanReader>, thread::JoinHandle<()>) {
    let (c2s_tx, c2s_rx) = mpsc::channel::<Vec<u8>>();
    let (s2c_tx, s2c_rx) = mpsc::channel::<Vec<u8>>();

    let server = thread::spawn(move || {
        let srv_reader = BufReader::new(ChanReader {
            rx: c2s_rx,
            buf: VecDeque::new(),
        });
        let srv_writer = ChanWriter { tx: s2c_tx };
        let chan = SlynkChannel::new(Box::new(srv_reader), Box::new(srv_writer));
        let vm = Vm::new();
        serve_slynk_channel(vm, &chan);
    });

    let client_w = ChanWriter { tx: c2s_tx };
    let client_r = BufReader::new(ChanReader {
        rx: s2c_rx,
        buf: VecDeque::new(),
    });
    (client_w, client_r, server)
}

fn rpc(
    w: &mut ChanWriter,
    r: &mut BufReader<ChanReader>,
    id: usize,
    form: &str,
) -> String {
    let msg = format!("(:emacs-rex {form} \"CL-USER\" t {id})");
    write_slynk_packet(w, &msg).unwrap();
    loop {
        let pkt = read_slynk_packet(r).unwrap().expect("expected packet");
        if pkt.starts_with("(:return ") {
            return pkt;
        }
    }
}

#[test]
fn slynk_and_swank_handshake_compile_autodoc_xref_and_completions() {
    let (mut client, mut reader, server) = spawn_slynk_pair();

    let info_slynk = rpc(&mut client, &mut reader, 1, "(slynk:connection-info)");
    assert!(info_slynk.contains("\"RUCL\""), "unexpected connection-info: {info_slynk}");

    let info_swank = rpc(&mut client, &mut reader, 2, "(swank:connection-info)");
    assert!(info_swank.contains("\"RUCL\""), "unexpected swank connection-info: {info_swank}");

    let comp = rpc(
        &mut client,
        &mut reader,
        3,
        r#"(slynk:compile-string-for-emacs "(defun helper-sum (a b) (+ a b)) (defun call-helper (n) (helper-sum n 10))" "buf" 1 "demo.lisp" nil)"#,
    );
    assert!(comp.contains(":compilation-result"), "unexpected compile res: {comp}");

    let adoc = rpc(&mut client, &mut reader, 4, "(slynk:autodoc \"helper-sum\")");
    assert!(adoc.contains("helper-sum"), "unexpected autodoc: {adoc}");

    let xref = rpc(&mut client, &mut reader, 5, "(slynk:xref :calls \"HELPER-SUM\")");
    assert!(xref.contains("CALL-HELPER"), "unexpected xref: {xref}");

    let defs = rpc(
        &mut client,
        &mut reader,
        6,
        "(slynk:find-definitions-for-emacs \"HELPER-SUM\")",
    );
    assert!(defs.contains("demo.lisp"), "unexpected find-definitions: {defs}");

    let comps = rpc(
        &mut client,
        &mut reader,
        7,
        "(slynk:simple-completions \"helper-\")",
    );
    assert!(comps.contains("helper-sum"), "unexpected completions: {comps}");

    let eval = rpc(&mut client, &mut reader, 8, "(slynk:listener-eval \"(call-helper 5)\")");
    assert!(eval.contains("\"15\""), "unexpected listener-eval: {eval}");

    drop(client);
    drop(reader);
    server.join().unwrap();
}

#[test]
fn slynk_suspended_debugger_and_inspector_round_trip() {
    let (mut client, mut reader, server) = spawn_slynk_pair();

    let _ = rpc(
        &mut client,
        &mut reader,
        1,
        r#"(slynk:listener-eval "(defun slynk-use-val (x) (let ((twice (* x 2))) (restart-case (error \"bad ~A\" twice) (use-value (v) :report \"Replace\" (+ twice v)))))")"#,
    );

    // Send crashing call and wait for `(:debug ...)` + `(:debug-activate ...)` events!
    write_slynk_packet(
        &mut client,
        "(:emacs-rex (slynk:listener-eval \"(slynk-use-val 6)\") \"CL-USER\" t 2)",
    )
    .unwrap();

    let mut saw_debug = false;
    let mut saw_activate = false;
    while !(saw_debug && saw_activate) {
        let pkt = read_slynk_packet(&mut reader).unwrap().unwrap();
        if pkt.starts_with("(:debug ") {
            saw_debug = true;
            assert!(pkt.contains("USE-VALUE"), "expected USE-VALUE restart: {pkt}");
        } else if pkt.starts_with("(:debug-activate ") {
            saw_activate = true;
        }
    }

    let bt = rpc(&mut client, &mut reader, 3, "(slynk:backtrace 0 10)");
    assert!(bt.contains("SLYNK-USE-VAL"), "expected frame in Slynk backtrace: {bt}");

    let locals = rpc(&mut client, &mut reader, 4, "(slynk:frame-locals-and-catch-tags 0)");
    assert!(locals.contains("TWICE") && locals.contains("\"12\""), "expected TWICE=12 local: {locals}");

    let eval_in = rpc(
        &mut client,
        &mut reader,
        5,
        "(slynk:eval-string-in-frame \"(+ twice 3)\" 0)",
    );
    assert!(eval_in.contains("\"15\""), "expected eval-in-frame=15: {eval_in}");

    // Inspector round-trip while suspended!
    let insp = rpc(&mut client, &mut reader, 6, "(slynk:init-inspector \"(list 'alpha 'beta)\")");
    assert!(insp.contains("ALPHA"), "unexpected init-inspector: {insp}");
    let part = rpc(&mut client, &mut reader, 7, "(slynk:inspect-nth-part 1)");
    assert!(part.contains("BETA"), "unexpected inspect-nth-part: {part}");
    let _popped = rpc(&mut client, &mut reader, 8, "(slynk:inspector-pop)");
    let _quit_insp = rpc(&mut client, &mut reader, 9, "(slynk:quit-inspector)");

    // Invoke restart 0 (USE-VALUE) with value 8 => (+ 12 8) = 20!
    write_slynk_packet(
        &mut client,
        "(:emacs-rex (slynk:invoke-nth-restart-for-emacs 1 0 \"8\") \"CL-USER\" t 10)",
    )
    .unwrap();

    let mut saw_debug_return = false;
    let mut eval_return = String::new();
    while !saw_debug_return || eval_return.is_empty() {
        let pkt = read_slynk_packet(&mut reader).unwrap().unwrap();
        if pkt.starts_with("(:debug-return ") {
            saw_debug_return = true;
        } else if pkt.starts_with("(:return ") && pkt.ends_with(" 2)") {
            eval_return = pkt;
        }
    }
    assert!(
        eval_return.contains("\"20\""),
        "expected resumed Slynk eval result 20: {eval_return}"
    );

    drop(client);
    drop(reader);
    server.join().unwrap();
}
