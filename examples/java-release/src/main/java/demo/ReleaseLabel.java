package demo;

import org.apache.commons.lang3.StringUtils;

public final class ReleaseLabel {
    static String format(String name) {
        return "Release " + StringUtils.defaultIfBlank(StringUtils.normalizeSpace(name), "candidate");
    }

    public static void main(String[] args) {
        System.out.println(format(String.join(" ", args)));
    }
}
