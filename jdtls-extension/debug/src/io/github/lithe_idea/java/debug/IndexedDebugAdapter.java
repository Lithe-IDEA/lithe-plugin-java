package io.github.lithe_idea.java.debug;

import java.util.concurrent.CompletableFuture;

import com.microsoft.java.debug.core.DebugSettings;
import com.microsoft.java.debug.core.adapter.AdapterUtils;
import com.microsoft.java.debug.core.adapter.DebugAdapter;
import com.microsoft.java.debug.core.adapter.ErrorCode;
import com.microsoft.java.debug.core.adapter.IDebugAdapterContext;
import com.microsoft.java.debug.core.adapter.IDebugRequestHandler;
import com.microsoft.java.debug.core.adapter.IEvaluationProvider;
import com.microsoft.java.debug.core.adapter.handler.ScopesRequestHandler;
import com.microsoft.java.debug.core.adapter.handler.SetVariableRequestHandler;
import com.microsoft.java.debug.core.adapter.variables.JavaLogicalStructureManager;
import com.microsoft.java.debug.core.adapter.variables.StackFrameReference;
import com.microsoft.java.debug.core.adapter.variables.VariableProxy;
import com.microsoft.java.debug.core.adapter.variables.VariableUtils;
import com.microsoft.java.debug.core.protocol.IProtocolServer;
import com.microsoft.java.debug.core.protocol.Messages.Response;
import com.microsoft.java.debug.core.protocol.Requests.Arguments;
import com.microsoft.java.debug.core.protocol.Requests.Command;
import com.microsoft.java.debug.core.protocol.Requests.ScopesArguments;
import com.microsoft.java.debug.core.protocol.Requests.SetVariableArguments;
import com.microsoft.java.debug.core.protocol.Responses.ScopesResponseBody;
import com.microsoft.java.debug.core.protocol.Responses.SetVariablesResponseBody;
import com.microsoft.java.debug.plugin.internal.JdtProviderContextFactory;
import com.sun.jdi.ArrayReference;
import com.sun.jdi.ArrayType;
import com.sun.jdi.ClassNotLoadedException;
import com.sun.jdi.InvalidTypeException;
import com.sun.jdi.ObjectReference;
import com.sun.jdi.Value;

final class IndexedDebugAdapter extends DebugAdapter {
	private static final String FRAME = "lithe-frame:";

	IndexedDebugAdapter(IProtocolServer server) {
		super(server, JdtProviderContextFactory.createProviderContext());
	}

	@Override
	protected void registerHandlerForDebug(IDebugRequestHandler handler) {
		// Handlers for a command run in sequence. Replace, never append a second writer.
		if (handler instanceof ScopesRequestHandler) {
			handler = new FrameScopes();
		} else if (handler instanceof SetVariableRequestHandler) {
			handler = new IndexedWrite();
		}
		super.registerHandlerForDebug(handler);
	}

	// java-debug drops parent links but propagates the internal scope key to every
	// child (including lazy and paged children). Keep the actual selected frame in
	// that key, not in session-global state. DAP scope names remain unchanged.
	private static final class FrameScopes extends ScopesRequestHandler {
		@Override
		public CompletableFuture<Response> handle(Command command, Arguments arguments, Response response,
				IDebugAdapterContext context) {
			int frameId = ((ScopesArguments) arguments).frameId;
			var pool = context.getRecyclableIdPool();
			return super.handle(command, arguments, response, context).thenApply(result -> {
				for (var scope : ((ScopesResponseBody) result.body).scopes) {
					if (pool.getObjectById(scope.variablesReference) instanceof VariableProxy root) {
						var scoped = new VariableProxy(root.getThread(), FRAME + frameId,
								root.getProxiedVariable(), null, null);
						scope.variablesReference = pool.addObject(root.getThreadId(), scoped);
					}
				}
				return result;
			});
		}
	}

	private static final class IndexedWrite extends SetVariableRequestHandler {
		@Override
		public CompletableFuture<Response> handle(Command command, Arguments arguments, Response response,
				IDebugAdapterContext context) {
			var args = (SetVariableArguments) arguments;
			var pool = context.getRecyclableIdPool();
			if (args.value == null || args.name == null || !args.name.matches("0|[1-9][0-9]{0,9}")
					|| !(pool.getObjectById(args.variablesReference) instanceof VariableProxy parent)
					|| !parent.getScope().startsWith(FRAME) || !parent.isIndexedVariable()
					|| !(parent.getProxiedVariable() instanceof ObjectReference target) || !needsExpression(target)) {
				return super.handle(command, arguments, response, context);
			}
			long index = Long.parseLong(args.name);
			int frameId = Integer.parseInt(parent.getScope().substring(FRAME.length()));
			if (!(pool.getObjectById(frameId) instanceof StackFrameReference frame)
					|| !frame.getThread().equals(parent.getThread()) || index > Integer.MAX_VALUE
					|| (target instanceof ArrayReference array && index >= array.length())) {
				throw AdapterUtils.createCompletionException("Invalid frame or element index", ErrorCode.SET_VARIABLE_FAILURE);
			}
			var engine = context.getProvider(IEvaluationProvider.class);
			// A single-element wrapper supplies Java boxing and distinguishes a successful
			// expression (even null or Throwable) from JDT returning a thrown exception.
			String expression = "java.util.Collections.singletonList((" + args.value + ")).toArray()";
			return engine.evaluate(expression, frame.getThread(), frame.getDepth())
					.thenComposeAsync(result -> {
						if (!(result instanceof ArrayReference values) || values.length() != 1) {
							throw AdapterUtils.createCompletionException("Element expression did not complete normally",
									ErrorCode.SET_VARIABLE_FAILURE);
						}
						if (pool.getObjectById(args.variablesReference) != parent || pool.getObjectById(frameId) != frame) {
							throw AdapterUtils.createCompletionException("The suspended frame changed during evaluation",
									ErrorCode.SET_VARIABLE_FAILURE);
						}
						return assign(engine, parent, target, (int) index, values.getValue(0));
					}).thenApply(value -> {
						response.body = describe(context, parent, args, value);
						return response;
					});
		}

		private static CompletableFuture<Value> assign(IEvaluationProvider engine, VariableProxy parent,
				ObjectReference target, int index, Value value) {
			if (target instanceof ArrayReference array) {
				try {
					array.setValue(index, value);
				} catch (ClassNotLoadedException | InvalidTypeException e) {
					throw AdapterUtils.createCompletionException(e.getMessage(), ErrorCode.SET_VARIABLE_FAILURE, e);
				}
				return CompletableFuture.completedFuture(value);
			}
			// The logical view uses toArray(), which is a copy. Write to the actual
			// List and report the new element, not the old value returned by set.
			return engine.invokeMethod(target, "set", "(ILjava/lang/Object;)Ljava/lang/Object;",
					new Value[] {target.virtualMachine().mirrorOf(index), value}, parent.getThread(), false)
					.thenApply(previous -> value);
		}

		private static SetVariablesResponseBody describe(IDebugAdapterContext context, VariableProxy parent,
				SetVariableArguments args, Value value) {
			var formatter = context.getVariableFormatter();
			var options = formatter.getDefaultOptions();
			VariableUtils.applyFormatterOptions(options, args.format != null && args.format.hex);
			int reference = 0;
			if (value instanceof ObjectReference object && VariableUtils.hasChildren(value, DebugSettings.getCurrent().showStaticVariables)) {
				String path = parent.getEvaluateName();
				String suffix = parent.getProxiedVariable() instanceof ArrayReference ? "[" + args.name + "]" : ".get(" + args.name + ")";
				var child = new VariableProxy(parent.getThread(), parent.getScope(), value, parent, path == null ? null : path + suffix);
				child.setIndexedVariable(value instanceof ArrayReference || JavaLogicalStructureManager.isIndexedVariable(object));
				reference = context.getRecyclableIdPool().addObject(parent.getThreadId(), child);
			}
			return new SetVariablesResponseBody(formatter.typeToString(value == null ? null : value.type(), options),
					formatter.valueToString(value, options), reference, value instanceof ArrayReference array ? array.length() : 0);
		}

		private static boolean needsExpression(ObjectReference target) {
			if (target instanceof ArrayReference array) {
				String component = ((ArrayType) array.referenceType()).componentSignature();
				return component.length() > 1 && !"Ljava/lang/String;".equals(component);
			}
			var structure = JavaLogicalStructureManager.getLogicalStructure(target);
			return structure != null && "java.util.List".equals(structure.getType());
		}
	}
}
