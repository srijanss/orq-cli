//! The stand-in agent the plug-in sessions are tried with.

use std::io::Write;
use std::process::{Command, Stdio};

use orq_test_support::{process_temp_dir, write_acp_agent};

#[test]
fn an_agent_that_does_nothing_in_its_turns_still_starts() {
    let agent = process_temp_dir().join("idle-acp-agent");
    write_acp_agent(&agent, "", "");

    let mut child = Command::new(&agent)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let request = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n";
    child.stdin.take().unwrap().write_all(request).unwrap();
    let said = child.wait_with_output().unwrap().stdout;

    let said = String::from_utf8(said).unwrap();
    assert!(said.contains("\"protocolVersion\":1"), "{said}");
}
