PREFIX ?= /usr/local

.PHONY: build install uninstall clean test

build:
	cargo build --release

test:
	cargo test

install:
	@test -f target/release/ved || { echo "Run 'make build' first."; exit 1; }
	install -d $(DESTDIR)$(PREFIX)/bin $(DESTDIR)$(PREFIX)/share/man/man1
	install -m 755 target/release/ved $(DESTDIR)$(PREFIX)/bin/ved
	install -m 644 ved.1 $(DESTDIR)$(PREFIX)/share/man/man1/ved.1

uninstall:
	rm -f $(DESTDIR)$(PREFIX)/bin/ved $(DESTDIR)$(PREFIX)/share/man/man1/ved.1

clean:
	cargo clean
