import { useEffect, useRef } from "react";
import "./VoiceOrb.css";

interface VoiceOrbProps {
  active: boolean;
  audioLevel?: number;
  disabled?: boolean;
  onToggle: (active: boolean) => void;
}

const vertexShaderSource = `
  attribute vec2 aPosition;

  void main() {
    gl_Position = vec4(aPosition, 0.0, 1.0);
  }
`;

const fragmentShaderSource = `
  precision mediump float;

  uniform float uTime;
  uniform float uActive;
  uniform float uAudioLevel;
  uniform vec2 uResolution;

  float dither(vec2 coordinate) {
    vec2 pixel = floor(mod(coordinate, 4.0));
    return (pixel.x + pixel.y * 4.0 + 0.5) / 16.0;
  }

  void main() {
    vec2 uv = gl_FragCoord.xy / uResolution;
    uv = uv * 2.0 - 1.0;
    uv.x *= uResolution.x / uResolution.y;

    float audioPulse = uAudioLevel * 0.2;
    float pulse = uActive * (0.055 + sin(uTime * 2.2) * 0.018) + audioPulse;
    float radius = 0.34 + pulse;
    float distanceFromCenter = length(uv);
    float edge = smoothstep(radius + 0.055, radius, distanceFromCenter)
      - smoothstep(radius, radius - 0.055, distanceFromCenter);
    float halo = exp(-12.0 * abs(distanceFromCenter - radius)) * (0.22 + uActive * 0.34 + audioPulse * 0.5);
    float intensity = clamp(edge + halo, 0.0, 1.0);
    float alpha = step(dither(gl_FragCoord.xy), intensity) * intensity;

    gl_FragColor = vec4(vec3(0.42, 0.84, 1.0) * alpha, alpha);
  }
`;

function createProgram(gl: WebGLRenderingContext): WebGLProgram | null {
  const compile = (type: number, source: string) => {
    const shader = gl.createShader(type);
    if (!shader) return null;

    gl.shaderSource(shader, source);
    gl.compileShader(shader);

    if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
      gl.deleteShader(shader);
      return null;
    }

    return shader;
  };

  const vertexShader = compile(gl.VERTEX_SHADER, vertexShaderSource);
  const fragmentShader = compile(gl.FRAGMENT_SHADER, fragmentShaderSource);
  if (!vertexShader || !fragmentShader) {
    if (vertexShader) gl.deleteShader(vertexShader);
    if (fragmentShader) gl.deleteShader(fragmentShader);
    return null;
  }

  const program = gl.createProgram();
  if (!program) return null;

  gl.attachShader(program, vertexShader);
  gl.attachShader(program, fragmentShader);
  gl.linkProgram(program);
  gl.deleteShader(vertexShader);
  gl.deleteShader(fragmentShader);

  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
    gl.deleteProgram(program);
    return null;
  }

  return program;
}

export function VoiceOrb({ active, audioLevel = 0, disabled = false, onToggle }: VoiceOrbProps) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  // Keep the latest level in a ref so audio updates never re-create the GL
  // context or shader program on every 20 ms chunk.
  const audioLevelRef = useRef(audioLevel);
  audioLevelRef.current = audioLevel;

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;

    let gl: WebGLRenderingContext | null = null;
    try {
      gl = canvas.getContext("webgl", { alpha: true, antialias: false });
    } catch {
      return;
    }
    if (!gl) return;

    const program = createProgram(gl);
    if (!program) return;

    const buffer = gl.createBuffer();
    if (!buffer) {
      gl.deleteProgram(program);
      return;
    }

    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, -1, 1, 1, -1, 1, 1]), gl.STATIC_DRAW);
    gl.useProgram(program);

    const position = gl.getAttribLocation(program, "aPosition");
    const time = gl.getUniformLocation(program, "uTime");
    const isActive = gl.getUniformLocation(program, "uActive");
    const audioLevelLoc = gl.getUniformLocation(program, "uAudioLevel");
    const resolution = gl.getUniformLocation(program, "uResolution");
    gl.enableVertexAttribArray(position);
    gl.vertexAttribPointer(position, 2, gl.FLOAT, false, 0, 0);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);

    const reducedMotion = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? false;
    let animationFrame: number | undefined;

    const render = (timestamp: number) => {
      const bounds = canvas.getBoundingClientRect();
      const pixelRatio = window.devicePixelRatio || 1;
      const width = Math.max(1, Math.round(bounds.width * pixelRatio));
      const height = Math.max(1, Math.round(bounds.height * pixelRatio));
      if (canvas.width !== width || canvas.height !== height) {
        canvas.width = width;
        canvas.height = height;
      }

      gl.viewport(0, 0, width, height);
      gl.clearColor(0, 0, 0, 0);
      gl.clear(gl.COLOR_BUFFER_BIT);
      if (time) gl.uniform1f(time, timestamp / 1000);
      if (isActive) gl.uniform1f(isActive, active ? 1 : 0);
      if (audioLevelLoc) gl.uniform1f(audioLevelLoc, audioLevelRef.current / 255);
      if (resolution) gl.uniform2f(resolution, width, height);
      gl.drawArrays(gl.TRIANGLES, 0, 6);

      if (!reducedMotion) animationFrame = requestAnimationFrame(render);
    };

    render(0);

    return () => {
      if (animationFrame) cancelAnimationFrame(animationFrame);
      gl.deleteBuffer(buffer);
      gl.deleteProgram(program);
    };
  }, [active]);

  return (
    <button
      className="voice-orb"
      type="button"
      aria-label={active ? "Stop voice input" : "Start voice input"}
      aria-pressed={active}
      disabled={disabled}
      data-active={active}
      onClick={() => onToggle(!active)}
    >
      <canvas ref={canvasRef} className="voice-orb__canvas" aria-hidden="true" />
      <span className="voice-orb__fallback" aria-hidden="true" />
    </button>
  );
}
