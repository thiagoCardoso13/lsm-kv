.PHONY: test lint evidence bench campaign report mutations

test:
	cargo test --release

lint:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings

# Captures what the crash and corruption tests print, for the report.
evidence:
	cargo test --release --test crash --test corruption -- --nocapture --test-threads=1 > docs/evidence.txt

# A campaign on seeds that were not used while the code was written.
campaign:
	cargo run --release --example campaign -- 1000000 5000 400 > docs/campaign.csv

bench:
	cargo run --release --example bench > docs/bench.csv

mutations:
	python3 scripts/mutation_check.py

report:
	python3 scripts/build_report.py
