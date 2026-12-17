# The CTGP mod library's unit tests (engine/mods/ctgp): make -C engine/mods/ctgp/tests run. They need no game profile and no host: the library sees the host only
# through engine/host/dm_mod.h's table, which t_host.h fills (Linux and macOS). Build output goes to build/ (not committed)
B = build
SAN ?=
CLANG = clang $(SAN)
CFLAGS = -O1 -g -Wall -Wextra -Wno-unused-function -D_GNU_SOURCE -I../../../host -include ../../../include/pn_rt_env.h   # the host table's env_get (t_host.h)
.DEFAULT_GOAL := run
HDR = ../ctgp.h ../../../host/dm_mod.h ../../../host/dm_input.h ../../../include/pn_rt_env.h t_host.h
$(B):
	mkdir -p $(B)
$(B)/t_mk8_cups: t_mk8_cups.c ../mk8_cups.c $(HDR) | $(B)
	$(CLANG) $(CFLAGS) -o $@ t_mk8_cups.c -lpthread
$(B)/t_mk8_hud: t_mk8_hud.c ../mk8_hud.c $(HDR) | $(B)
	$(CLANG) $(CFLAGS) -o $@ t_mk8_hud.c -lpthread
run: $(B)/t_mk8_cups $(B)/t_mk8_hud
	TMPDIR="$(abspath $(B))" $(B)/t_mk8_cups 2>/dev/null
	$(B)/t_mk8_hud 2>/dev/null
clean:
	rm -rf $(B)
.PHONY: run clean
