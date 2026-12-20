# theater_tizen build: Rust -> WebAssembly -> Tizen widget package (.wgt).
#
#   make            build the wasm module and package build/theater_tizen.wgt
#   make install    package, then install via the Tizen CLI (Tizen Studio
#                   must be on PATH with a connected/developer-mode TV)
#   make clean      remove build artifacts
#
# The wasm32 target is needed once: rustup target add wasm32-unknown-unknown

PACKAGE := theater_tizen
WASM := ../target/wasm32-unknown-unknown/release/$(PACKAGE).wasm
STAGING := build/staging
WGT := build/$(PACKAGE).wgt

.PHONY: all install clean

all: $(WGT)

$(WASM): $(wildcard src/*.rs) Cargo.toml
	cd .. && cargo build --release --target wasm32-unknown-unknown -p $(PACKAGE)

$(WGT): $(WASM) config.xml web/index.html web/shim.js web/style.css web/images/icon.png
	rm -rf $(STAGING)
	mkdir -p $(STAGING)
	cp config.xml $(STAGING)/
	cp -r web/* $(STAGING)/
	cp $(WASM) $(STAGING)/
	cd $(STAGING) && zip -qr ../$(PACKAGE).wgt .
	@echo "packaged $$(pwd)/$(WGT)"

install: $(WGT)
	tizen install $(WGT)

clean:
	rm -rf build