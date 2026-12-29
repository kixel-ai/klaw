import java.io.File;
import java.io.PrintStream;
import java.net.URL;
import java.net.URLClassLoader;
import java.nio.file.Files;

import tlc2.TLC;
import tlc2.TLCGlobals;
import tlc2.output.EC;
import tlc2.tool.ModelChecker;
import util.SimpleFilenameToStream;

// One JVM per worker. Only the JDK is shared between cases, never TLC's mutable statics.
public final class TlcBatch {
	public static class Check {
		public static int run(File dir) throws Exception {
			// Follow TLC.main up to process(), avoiding its System.exit.
			TLC tlc = new TLC();
			String[] args = {
				"-workers", "1", "-metadir", new File(dir, "states").getPath(), new File(dir, "Case").getPath()
			};
			if (!tlc.handleParameters(args)) {
				throw new IllegalArgumentException("Invalid TLC arguments for " + dir);
			}
			tlc.setResolver(new SimpleFilenameToStream());
			try {
				return EC.ExitStatus.errorConstantToExitStatus(tlc.process());
			} finally {
				// Otherwise RMI keeps the fingerprint set and its class loader alive after the run.
				if (TLCGlobals.mainChecker instanceof ModelChecker) {
					((ModelChecker) TLCGlobals.mainChecker).theFPSet.unexportObject(true);
				}
			}
		}
	}

	public static void main(String[] args) {
		// TLC 1.7.4 leaves an idle executor after printing each temporal counterexample.
		// Exit once per batch, even on a driver failure. Rust requires a status for every case.
		try {
			batch(args);
		} catch (Throwable error) {
			error.printStackTrace();
			System.exit(1);
		}
		System.exit(0);
	}

	private static void batch(String[] args) throws Exception {
		URL[] path = {new File(".").toURI().toURL(), new File(args[0]).toURI().toURL()};
		PrintStream out = System.out, err = System.err;
		for (int i = 1; i < args.length; i++) {
			File dir = new File(args[i]).getAbsoluteFile();
			try (URLClassLoader loader = new URLClassLoader(path, ClassLoader.getSystemClassLoader().getParent());
				 PrintStream log = new PrintStream(new File(dir, "log"))) {
				System.setOut(log);
				System.setErr(log);
				Class<?> check = loader.loadClass("TlcBatch$Check");
				int code = (int) check.getMethod("run", File.class).invoke(null, dir);
				if (log.checkError()) {
					throw new java.io.IOException("Could not write TLC output in " + dir);
				}
				Files.write(new File(dir, "status").toPath(), Integer.toString(code).getBytes());
			} finally {
				System.setOut(out);
				System.setErr(err);
			}
		}
	}
}
