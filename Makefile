PREFIX ?= /usr/local
DESTDIR ?=
APP_ID = org.bubbledesk.BubbleDesk
BIN ?= target/release/bubbledesk
data = $(DESTDIR)$(PREFIX)/share

.PHONY: build check install uninstall

build:
	cargo build --release --locked

check:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings
	cargo test

# Does not build, so it can safely be run with elevated privileges.
install:
	install -Dm755 $(BIN) $(DESTDIR)$(PREFIX)/bin/bubbledesk
	install -Dm644 resources/$(APP_ID).desktop $(data)/applications/$(APP_ID).desktop
	install -Dm644 resources/$(APP_ID).metainfo.xml $(data)/metainfo/$(APP_ID).metainfo.xml
	install -Dm644 resources/icons/hicolor/scalable/apps/$(APP_ID).svg $(data)/icons/hicolor/scalable/apps/$(APP_ID).svg
	install -Dm644 LICENSE $(data)/licenses/bubbledesk/LICENSE

uninstall:
	rm -f $(DESTDIR)$(PREFIX)/bin/bubbledesk
	rm -f $(data)/applications/$(APP_ID).desktop
	rm -f $(data)/metainfo/$(APP_ID).metainfo.xml
	rm -f $(data)/icons/hicolor/scalable/apps/$(APP_ID).svg
	rm -rf $(data)/licenses/bubbledesk
