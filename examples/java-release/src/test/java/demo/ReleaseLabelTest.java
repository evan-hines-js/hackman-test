package demo;

import org.junit.Test;
import static org.junit.Assert.assertEquals;

public class ReleaseLabelTest {
    @Test public void formatsReleaseName() {
        assertEquals("Release Java 17", ReleaseLabel.format("  Java   17 "));
    }

    @Test public void givesBlankReleasesADefaultName() {
        assertEquals("Release candidate", ReleaseLabel.format("   "));
    }
}
