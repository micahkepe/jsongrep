# See: <https://just.systems/man/en/>
set default-list

# Run formatting with overrides.
[group("dev")]
fmt:
    RUSTFMT="$(rustup which rustfmt --toolchain nightly)" ~/.cargo/bin/cargo +nightly fmt

# Update all submodules.
[group("bench")]
[private]
_update-submodules:
    git submodule update --init --recursive --remote

# Run Criterion benchmarks.
[group("bench")]
bench *ARGS: bench-download
    cargo bench --bench query {{ ARGS }}

# Download data for the Criterion benchmarks.
[group("bench")]
bench-download: _update-submodules
    #!/usr/bin/env bash
    mkdir -p benches/data
    if [[ ! -f "{{ justfile_directory() }}/benches/data/citylots.json" ]]; then
      curl -Lo benches/data/citylots.json \
        https://raw.githubusercontent.com/zemirco/sf-city-lots-json/master/citylots.json
    fi

# Publish Criterion results to gh-pages
[group("bench")]
bench-publish:
    @echo "Publishing criterion results to gh-pages..."
    ghp-import -n -p -f target/criterion
