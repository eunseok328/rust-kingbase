use criterion::{Criterion, criterion_group, criterion_main};
use kingbase::{Client, NoTls};

// spawned: 249us 252us 255us
// local: 214us 216us 219us
fn query_prepared(c: &mut Criterion) {
    let Ok(url) = std::env::var("KINGBASE_TEST_URL") else {
        eprintln!("Skipping database benchmark. Set KINGBASE_TEST_URL to run it.");
        return;
    };
    let mut client = Client::connect(&url, NoTls).unwrap();

    let stmt = client.prepare("SELECT $1::INT8").unwrap();

    c.bench_function("query_prepared", move |b| {
        b.iter(|| client.query(&stmt, &[&1i64]).unwrap())
    });
}

criterion_group!(group, query_prepared);
criterion_main!(group);
