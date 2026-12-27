package io.github.lithe_idea.java.projectmodel;

import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

import org.eclipse.core.resources.IProject;
import org.eclipse.core.resources.ResourcesPlugin;
import org.eclipse.core.runtime.IProgressMonitor;
import org.eclipse.jdt.core.IClasspathEntry;
import org.eclipse.jdt.core.IJavaElement;
import org.eclipse.jdt.core.IJavaProject;
import org.eclipse.jdt.core.IModuleDescription;
import org.eclipse.jdt.core.IOrdinaryClassFile;
import org.eclipse.jdt.core.IPackageFragment;
import org.eclipse.jdt.core.IPackageFragmentRoot;
import org.eclipse.jdt.core.JavaCore;
import org.eclipse.jdt.core.JavaModelException;
import org.eclipse.jdt.ls.core.internal.IDelegateCommandHandler;
import org.eclipse.jdt.ls.core.internal.JDTUtils;

/**
 * Lazy read-only outline of the binary roots in this server's Java model.
 * The argument is compared against current handles. It is never interpreted
 * as a path or used to create an element outside the resolved build path.
 */
public final class LibraryCommandHandler implements IDelegateCommandHandler {
	private static final String COMMAND = "lithe.java.projectModel.libraries";
	private static final String JRE = "org.eclipse.jdt.launching.JRE_CONTAINER";
	private static final int MAX_ENTRIES = 8192;

	@Override
	public Object executeCommand(String commandId, List<Object> arguments, IProgressMonitor monitor) throws Exception {
		if (!COMMAND.equals(commandId)) {
			throw new UnsupportedOperationException(commandId);
		}
		List<?> args = arguments == null ? List.of() : arguments;
		if (args.size() > 2 || !args.stream().allMatch(String.class::isInstance)) {
			throw new IllegalArgumentException(COMMAND);
		}
		List<Object> entries = new ArrayList<>();
		Set<String> unique = new HashSet<>();
		projects: for (IProject p : ResourcesPlugin.getWorkspace().getRoot().getProjects()) {
			if (full(entries, monitor)) {
				break;
			}
			IJavaProject project = JavaCore.create(p);
			if (!p.isAccessible() || !project.exists()) {
				continue;
			}
			for (IPackageFragmentRoot root : project.getPackageFragmentRoots()) {
				if (full(entries, monitor)) {
					break projects;
				}
				if (root.getKind() != IPackageFragmentRoot.K_BINARY) {
					continue;
				}
				String id = root.getHandleIdentifier();
				if (args.isEmpty()) {
					String path = root.getPath().toOSString();
					String name = root.getElementName();
					if (!unique.add(path + '\0' + name)) {
						continue;
					}
					IClasspathEntry entry = root.getRawClasspathEntry();
					boolean runtime = entry != null && JRE.equals(entry.getPath().segment(0));
					if (runtime && "jrt-fs.jar".equals(root.getPath().lastSegment())) {
						IModuleDescription module = root.getModuleDescription();
						if (module != null) {
							name = module.getElementName();
						}
					}
					entries.add(Map.of("id", id, "name", name, "path", path, "runtime", runtime));
				} else if (id.equals(args.get(0))) {
					children(root, args, entries, monitor);
					break projects;
				}
			}
		}
		return Map.of("version", 1, "entries", entries, "truncated", entries.size() >= MAX_ENTRIES);
	}

	private static boolean full(List<Object> entries, IProgressMonitor monitor) {
		return entries.size() >= MAX_ENTRIES || (monitor != null && monitor.isCanceled());
	}

	private static void children(IPackageFragmentRoot root, List<?> args, List<Object> entries,
			IProgressMonitor monitor) throws JavaModelException {
		for (IJavaElement element : root.getChildren()) {
			if (full(entries, monitor)) {
				return;
			}
			if (!(element instanceof IPackageFragment pkg)) {
				continue;
			}
			if (args.size() == 1) {
				if (pkg.hasChildren()) {
					entries.add(pkg.getElementName());
				}
			} else if (pkg.getElementName().equals(args.get(1))) {
				for (IOrdinaryClassFile file : pkg.getOrdinaryClassFiles()) {
					if (full(entries, monitor)) {
						return;
					}
					String name = file.getElementName();
					if (!name.endsWith(".class") || name.indexOf('$') >= 0 || name.equals("package-info.class")) {
						continue;
					}
					String uri = JDTUtils.toUri(file);
					if (uri != null && uri.startsWith("jdt:")) {
						entries.add(Map.of("name", name.substring(0, name.length() - 6), "uri", uri));
					}
				}
				return;
			}
		}
	}
}
