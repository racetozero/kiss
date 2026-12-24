use std::io::BufRead;
fn main() {
    for line in std::io::stdin().lock().split(b'\0') {
        match serde_json::from_slice::<serde_json::Value>(&line.unwrap()) {
            Ok(v) => println!("ok {}", v),
            Err(e) => println!("err {}", e),
        }
    }
}
