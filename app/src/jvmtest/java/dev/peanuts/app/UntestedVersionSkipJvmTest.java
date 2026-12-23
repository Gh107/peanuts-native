package dev.peanuts.app;

public final class UntestedVersionSkipJvmTest {
    public static void main(String[] args) {
        String firstBuild = "0100000000AB0000:65536:abcdef123456";
        String updatedBuild = "0100000000AB0000:131072:fedcba654321";

        String firstKey = UntestedVersionSkip.preferenceKey(firstBuild);
        String sameBuildKey = UntestedVersionSkip.preferenceKey(firstBuild);
        String updatedKey = UntestedVersionSkip.preferenceKey(updatedBuild);

        check(firstKey != null, "known build has a preference key");
        check(firstKey.equals(sameBuildKey), "same build has the same preference key");
        check(!firstKey.equals(updatedKey), "updated build has a different preference key");
        check(UntestedVersionSkip.preferenceKey(null) == null, "unknown build has no preference key");

        System.out.println("ok 4");
    }

    private static void check(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }
}