package dev.peanuts.app;

import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.Map;

/**
 * The variables set in the packer's process for the tool that runs next. The process outlives a job, so a variable only one job sets (a line of its ondevice/env.txt)
 * would reach every tool after it, another game's too: the shaders captured for one game went into the split of the next one (issue #3928). clear() gives the process
 * back the environment it had, so each tool starts from what a new process has.
 */
final class ToolEnv {
    /** The process's own environment: android.system.Os on the phone, a map in the test. get: null for a variable that is not there */
    interface Access {
        String get(String key);
        void set(String key, String value);
        void unset(String key);
    }

    final Map<String, String> vars = new LinkedHashMap<>();   // what is set for the tools; also the lock
    private final Map<String, String> before = new HashMap<>();   // for each of them, the value the process had (null: none)
    private final Access process;

    ToolEnv(Access process) { this.process = process; }

    void set(String key, String value) {
        synchronized (vars) {
            if (!vars.containsKey(key)) before.put(key, process.get(key));
            vars.put(key, value);
            process.set(key, value);
        }
    }

    /** Takes back every variable set since the last clear() */
    void clear() {
        synchronized (vars) {
            for (String key : vars.keySet()) {
                String was = before.get(key);
                if (was == null) process.unset(key); else process.set(key, was);
            }
            vars.clear();
            before.clear();
        }
    }
}
