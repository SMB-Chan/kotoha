.PHONY: build test test-cpp check-py bench clean

build:
	cargo build --release --workspace

test: test-cpp check-py
	cargo test --workspace

test-cpp:
	g++ -std=c++17 -Wall -Wextra -Werror fcitx5/tests/test_daemon_client.cpp -o /tmp/test_linuxime_cpp
	/tmp/test_linuxime_cpp
	rm -f /tmp/test_linuxime_cpp

check-py:
	python3 -m py_compile ibus/linuxime_ibus.py gui/linuxime_settings.py scripts/patch_zenz_gguf.py

bench:
	./linuxime bench

clean:
	cargo clean
