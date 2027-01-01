// 伪装 WebGL / WebGPU 的 GPU 信息：容器里只能软件渲染（Mesa llvmpipe），
// 但很多反爬检测只检查 UNMASKED_VENDOR/RENDERER 是否包含 Intel/AMD/NVIDIA，
// 以及 navigator.gpu.requestAdapter() 是否可用。这里在页面脚本执行前注入，
// 只替换对外暴露的字符串/适配器信息，不改变真实渲染路径。
export const DEFAULT_GPU_SPOOF = {
  webglVendor: 'Google Inc. (Intel)',
  webglRenderer:
    'ANGLE (Intel, Mesa Intel(R) UHD Graphics 620 (KBL GT2), OpenGL 4.6 (Core Profile) Mesa 23.3.6)',
  webgpuVendor: 'intel',
  webgpuArchitecture: 'gen-9',
  webgpuDevice: '0x5917',
  webgpuDescription: 'Intel(R) UHD Graphics 620 (KBL GT2)',
};

export function buildGpuSpoofScript(overrides = {}) {
  const info = { ...DEFAULT_GPU_SPOOF, ...overrides };
  const json = JSON.stringify(info);
  return `(() => {
  'use strict';
  const GPU = ${json};
  const UNMASKED_VENDOR_WEBGL = 0x9245;
  const UNMASKED_RENDERER_WEBGL = 0x9246;
  const nativeToString = Function.prototype.toString;
  const nativeStrings = new WeakMap();

  function patchGetParameter(proto) {
    if (!proto || typeof proto.getParameter !== 'function') return;
    const original = proto.getParameter;
    if (original.__gpuSpoofPatched) return;
    const replacement = function getParameter(parameter) {
      if (parameter === UNMASKED_VENDOR_WEBGL) return GPU.webglVendor;
      if (parameter === UNMASKED_RENDERER_WEBGL) return GPU.webglRenderer;
      return Reflect.apply(original, this, arguments);
    };
    try { Object.defineProperty(replacement, '__gpuSpoofPatched', { value: true }); } catch {}
    nativeStrings.set(replacement, 'function getParameter() { [native code] }');
    try {
      Object.defineProperty(proto, 'getParameter', {
        value: replacement,
        configurable: true,
        writable: true,
        enumerable: true,
      });
    } catch {}
  }

  patchGetParameter(window.WebGLRenderingContext && window.WebGLRenderingContext.prototype);
  patchGetParameter(window.WebGL2RenderingContext && window.WebGL2RenderingContext.prototype);

  // 保持 Function.prototype.toString 对修补后的 getParameter 仍返回 native 形式。
  const toStringReplacement = function toString() {
    if (nativeStrings.has(this)) return nativeStrings.get(this);
    return nativeToString.call(this);
  };
  nativeStrings.set(toStringReplacement, 'function toString() { [native code] }');
  try {
    Object.defineProperty(Function.prototype, 'toString', {
      value: toStringReplacement,
      configurable: true,
      writable: true,
      enumerable: false,
    });
  } catch {}

  function adapterInfo() {
    return {
      vendor: GPU.webgpuVendor,
      architecture: GPU.webgpuArchitecture,
      device: GPU.webgpuDevice,
      description: GPU.webgpuDescription,
      isFallbackAdapter: false,
    };
  }

  function wrapAdapter(adapter) {
    if (!adapter) return makeFakeAdapter();
    return new Proxy(adapter, {
      get(target, prop, receiver) {
        if (prop === 'info') return adapterInfo();
        if (prop === 'requestAdapterInfo') return () => Promise.resolve(adapterInfo());
        if (prop === 'isFallbackAdapter') return false;
        const value = Reflect.get(target, prop, receiver);
        return typeof value === 'function' ? value.bind(target) : value;
      },
    });
  }

  function makeFakeDevice() {
    return {
      features: new Set(),
      limits: {},
      lost: new Promise(() => {}),
      queue: {
        submit() {},
        writeBuffer() {},
        writeTexture() {},
        onSubmittedWorkDone() { return Promise.resolve(); },
      },
      createShaderModule() {
        return { getCompilationInfo() { return Promise.resolve({ messages: [] }); } };
      },
      createBuffer() { return {}; },
      createTexture() { return {}; },
      createSampler() { return {}; },
      createBindGroupLayout() { return {}; },
      createPipelineLayout() { return {}; },
      createBindGroup() { return {}; },
      createComputePipeline() { return {}; },
      createRenderPipeline() { return {}; },
      createCommandEncoder() { return { finish() { return {}; } }; },
      destroy() {},
    };
  }

  function makeFakeAdapter() {
    return {
      info: adapterInfo(),
      features: new Set(),
      limits: {},
      isFallbackAdapter: false,
      requestAdapterInfo() { return Promise.resolve(adapterInfo()); },
      requestDevice() { return Promise.resolve(makeFakeDevice()); },
    };
  }

  const realGpu = navigator.gpu;
  if (realGpu) {
    const proto = Object.getPrototypeOf(realGpu);
    const originalRequestAdapter = proto && proto.requestAdapter;
    if (typeof originalRequestAdapter === 'function' && !originalRequestAdapter.__gpuSpoofPatched) {
      const replacement = function requestAdapter() {
        return Promise.resolve(Reflect.apply(originalRequestAdapter, this, arguments))
          .then((adapter) => wrapAdapter(adapter))
          .catch(() => makeFakeAdapter());
      };
      try { Object.defineProperty(replacement, '__gpuSpoofPatched', { value: true }); } catch {}
      nativeStrings.set(replacement, 'function requestAdapter() { [native code] }');
      try {
        Object.defineProperty(proto, 'requestAdapter', {
          value: replacement,
          configurable: true,
          writable: true,
          enumerable: true,
        });
      } catch {}
    }
  } else {
    const fakeGpu = {
      requestAdapter() { return Promise.resolve(makeFakeAdapter()); },
      getPreferredCanvasFormat() { return 'bgra8unorm'; },
    };
    let installed = false;
    try {
      Object.defineProperty(Navigator.prototype, 'gpu', {
        configurable: true,
        enumerable: true,
        get() { return fakeGpu; },
      });
      installed = true;
    } catch {}
    if (!installed) {
      try {
        Object.defineProperty(navigator, 'gpu', {
          configurable: true,
          enumerable: true,
          get() { return fakeGpu; },
        });
      } catch {}
    }
  }
})();`;
}
