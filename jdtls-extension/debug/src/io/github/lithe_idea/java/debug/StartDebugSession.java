package io.github.lithe_idea.java.debug;

import java.io.IOException;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.util.List;
import java.util.logging.Level;
import java.util.logging.Logger;

import org.eclipse.core.runtime.IProgressMonitor;
import org.eclipse.jdt.ls.core.internal.IDelegateCommandHandler;

import com.microsoft.java.debug.core.Configuration;
import com.microsoft.java.debug.core.adapter.ProtocolServer;

/** One loopback connection per tcpLanguageServer launch, no forwarding proxy. */
public final class StartDebugSession implements IDelegateCommandHandler {
	@Override
	public Object executeCommand(String commandId, List<Object> arguments, IProgressMonitor monitor) throws IOException {
		if (!"lithe.java.startDebugSession".equals(commandId)) {
			throw new UnsupportedOperationException(commandId);
		}
		ServerSocket listener = new ServerSocket(0, 1, InetAddress.getByName("127.0.0.1"));
		try {
			listener.setSoTimeout(30000);
			int port = listener.getLocalPort();
			Thread.ofPlatform().daemon().name("Lithe Java Debug").start(() -> serve(listener));
			return port;
		} catch (IOException | RuntimeException e) {
			listener.close();
			throw e;
		}
	}

	private static void serve(ServerSocket listener) {
		try (listener; Socket connection = listener.accept()) {
			listener.close();
			new ProtocolServer(connection.getInputStream(), connection.getOutputStream(),
					IndexedDebugAdapter::new).run();
		} catch (IOException e) {
			Logger.getLogger(Configuration.LOGGER_NAME).log(Level.WARNING, "Java debug connection failed", e);
		}
	}
}
