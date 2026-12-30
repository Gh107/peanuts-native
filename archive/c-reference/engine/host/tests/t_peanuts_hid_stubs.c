// for building t_peanuts_padgate.c (over t_hid.c, with t_hid_stubs.c) on a Linux PC: the front end's join screen as the pad gate test wants it

// The front end's join screen (hle_hid.c has the weak default): counts its openings, one player joins
int front_calls;
int front_controller_support(const void *arg, int *count) { (void)arg; front_calls++; if (count) *count = 1; return 1; }
