//! Polaris / non-MeshShader lowering: compute writes compact bounded records;
//! a vertex shader pulls triangle corners from them. No mesh hardware is used.
//! The native program, resource bindings and LDS lowering stay the same.

use super::HostShader;
use super::bitcode::{Attr, Bin, Cast, Term, V};
use super::container::SigElement;
use super::shader::{Shader, flags};
use crate::{Container, FourCC, HwStage, ShaderError};

/// Compute output is root UAV `u0` in this reserved space.
pub const SPACE: u32 = 3;
/// Vertex input is root SRV `t251` in `ROOT_CBV_SPACE` (outside title slots
/// and outside `SLOT_TABLE_STRIDES=252`, `SLOT_FAULTS=253`, `SLOT_MEMORY=254`,
/// `SLOT_STRIDES=255`).
pub const VERTEX_SRV: u8 = 251;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub vertices: u32,
    pub primitives: u32,
    pub vertex_stride: u32,
    pub primitive_stride: u32,
}

impl Layout {
    pub fn vertex_base(self) -> u32 {
        // Packed 4-byte primitive word: i0 | (i1 << 8) | (i2 << 16) | (valid << 24).
        self.primitives * 4
    }
    pub fn primitive_base(self) -> u32 {
        self.vertex_base() + self.vertices * self.vertex_stride
    }
    pub fn bytes(self) -> u32 {
        self.primitive_base() + self.primitives * self.primitive_stride
    }
    /// Bounded scratch for one dispatch. Reject before allocating or recording work.
    pub fn allocation(self, groups: u32) -> Option<u64> {
        let bytes = u64::from(self.bytes()).checked_mul(u64::from(groups))?;
        (groups > 0 && groups <= 65535 && bytes <= 32 * 1024 * 1024).then_some(bytes)
    }
}

pub struct Fallback {
    pub compute: HostShader,
    pub vertex: HostShader,
    pub layout: Layout,
}

fn compact_stride(elements: &[SigElement]) -> u32 {
    elements.iter().map(|e| u32::from(e.cols.clamp(1, 4)) * 4).sum()
}

fn element_offset(elements: &[SigElement], index: usize) -> u32 {
    elements[..index]
        .iter()
        .map(|e| u32::from(e.cols.clamp(1, 4)) * 4)
        .sum()
}

pub fn translate(bytes: &[u8]) -> Result<Fallback, ShaderError> {
    let c = Container::parse(bytes)?;
    let part = c
        .part(FourCC::DXIL)
        .or(c.part(FourCC::ACCC))
        .ok_or(ShaderError::Malformed("no DXIL part"))?;
    let native = crate::native_programs(part.data)?
        .into_iter()
        .find(|n| n.stage == HwStage::Ms)
        .ok_or(ShaderError::Malformed("no mesh program"))?;
    let crate::native::StageIo::Ms(ms) = &native.io else {
        unreachable!()
    };
    if ms.threads == 0 || ms.max_vertices == 0 || ms.max_primitives == 0 {
        return Err(ShaderError::Malformed("empty mesh limits"));
    }
    let p = crate::spill::build(&native)?;
    let st = crate::structure::structure(&p);
    let res = crate::resource::track(&p, &native.layout, native.stage, st.as_ref().ok())?;
    let io = crate::io::raise(&p, &native)?;
    let st = st?;
    let original = super::emit(&c, &native, &p, &st, &io, &res)?;
    let out = Container::parse(&original.dxil)?;
    let outputs = super::signature(out.part(FourCC::OSG1).ok_or(ShaderError::Malformed("no OSG1"))?.data)?;
    let prims = out
        .part(FourCC::PSG1)
        .map(|p| super::signature(p.data))
        .transpose()?
        .unwrap_or_default();
    // In our mesh-compute lowering, thread `n` writes only vertex `n` and primitive `n`,
    // so slots past `ms.threads` are provably unreachable and can always be trimmed.
    let max_vertices = ms.max_vertices.min(ms.threads);
    let max_primitives = ms.max_primitives.min(ms.threads);
    let layout = Layout {
        vertices: max_vertices,
        primitives: max_primitives,
        vertex_stride: compact_stride(&outputs),
        primitive_stride: compact_stride(&prims),
    };
    if ms.threads == 0
        || layout.vertices == 0
        || layout.vertices > 255
        || layout.primitives == 0
        || prims.iter().any(|e| e.kind != 0)
    {
        return Err(ShaderError::Unsupported {
            offset: 0,
            what: "mesh fallback limits or primitive system values",
        });
    }
    let vertex = vertex_shader(layout, outputs, prims);
    let compute = super::emit_mesh_compute(&c, &native, &p, &st, &io, &res)?;
    Ok(Fallback {
        compute,
        vertex,
        layout,
    })
}

impl Shader {
    fn mesh_layout(&self) -> Layout {
        let m = self.mesh.expect("mesh lowering");
        Layout {
            vertices: m.max_vertices,
            primitives: m.max_primitives,
            vertex_stride: compact_stride(&self.outputs),
            primitive_stride: compact_stride(&self.prims),
        }
    }

    fn mesh_output_handle(&mut self) -> V {
        if let Some(h) = self.mesh_uav {
            return h;
        }
        let args = [
            self.m.i32(0),
            self.m.i32(0),
            self.m.i32(SPACE),
            self.m.i8(1), // UAV
        ];
        let bind = self.m.aggregate(self.t.bind, &args);
        let z = self.m.i32(0);
        let nonuniform = self.m.bool(false);
        let h = self.op(
            self.entry,
            "createHandleFromBinding",
            Attr::ReadNone,
            self.t.handle,
            217,
            &[bind, z, nonuniform],
        );
        let h = self.annotate(self.entry, h, 11 | 0x1000, 0);
        self.mesh_uav = Some(h);
        self.flags |= flags::RAW_BUFFERS;
        h
    }

    fn mesh_address(&mut self, block: usize, index: V, stride: u32, offset: u32) -> V {
        let zero = self.m.i32(0);
        let group = self.op(block, "groupId.i32", Attr::ReadNone, self.t.i32, 94, &[zero]);
        let size = self.m.i32(self.mesh_layout().bytes());
        let group = self.m.bin(block, Bin::Mul, group, size);
        let stride = self.m.i32(stride);
        let index = self.m.bin(block, Bin::Mul, index, stride);
        let offset = self.m.i32(offset);
        let at = self.m.bin(block, Bin::Add, group, index);
        self.m.bin(block, Bin::Add, at, offset)
    }

    fn mesh_word(&mut self, block: usize, address: V, value: V) {
        let h = self.mesh_output_handle();
        let undef = self.m.undef(self.t.i32);
        let mask = self.m.i8(1);
        let align = self.m.i32(4);
        self.op(
            block,
            "rawBufferStore.i32",
            Attr::NoUnwind,
            self.t.void,
            140,
            &[h, address, undef, value, undef, undef, undef, mask, align],
        );
    }

    /// Marks a primitive slot as culled (`0`) with a single 4-byte store.
    pub(super) fn mesh_cull_primitive(&mut self, block: usize, primitive: V) {
        let zero = self.m.i32(0);
        let at = self.mesh_address(block, primitive, 4, 0);
        self.mesh_word(block, at, zero);
    }

    /// Validates once at write time and stores all three 8-bit triangle indices
    /// plus a validity bit (`bit 24`) in a single 4-byte word (`0` if culled/degenerate).
    pub(super) fn mesh_indices(
        &mut self,
        block: usize,
        primitive: V,
        indices: [V; 3],
        culled: V,
    ) {
        use super::bitcode::pred;
        let eq01 = self.m.cmp(block, pred::EQ, indices[0], indices[1]);
        let eq02 = self.m.cmp(block, pred::EQ, indices[0], indices[2]);
        let eq12 = self.m.cmp(block, pred::EQ, indices[1], indices[2]);
        let dup = self.m.bin(block, Bin::Or, eq01, eq02);
        let dup = self.m.bin(block, Bin::Or, dup, eq12);
        let invalid = self.m.bin(block, Bin::Or, culled, dup);

        let sh8 = self.m.i32(8);
        let sh16 = self.m.i32(16);
        let valid_flag = self.m.i32(0x0100_0000);
        let zero = self.m.i32(0);

        let p1 = self.m.bin(block, Bin::Shl, indices[1], sh8);
        let p2 = self.m.bin(block, Bin::Shl, indices[2], sh16);
        let packed = self.m.bin(block, Bin::Or, indices[0], p1);
        let packed = self.m.bin(block, Bin::Or, packed, p2);
        let packed = self.m.bin(block, Bin::Or, packed, valid_flag);
        let word = self.m.select(block, invalid, zero, packed);

        let at = self.mesh_address(block, primitive, 4, 0);
        self.mesh_word(block, at, word);
    }

    pub(super) fn mesh_store(
        &mut self,
        block: usize,
        primitive: bool,
        element: u32,
        column: u32,
        index: V,
        value: V,
    ) {
        let layout = self.mesh_layout();
        let elem_off = if primitive {
            element_offset(&self.prims, element as usize)
        } else {
            element_offset(&self.outputs, element as usize)
        };
        let (base, stride) = if primitive {
            (layout.primitive_base(), layout.primitive_stride)
        } else {
            (layout.vertex_base(), layout.vertex_stride)
        };
        let at = self.mesh_address(block, index, stride, base + elem_off + column * 4);
        self.mesh_word(block, at, value);
    }
}

fn load(s: &mut Shader, block: usize, handle: V, address: V) -> V {
    let result = s.m.named_struct("dx.types.ResRet.i32", vec![s.t.i32; 5]);
    let undef = s.m.undef(s.t.i32);
    let mask = s.m.i8(1);
    let align = s.m.i32(4);
    let r = s.op(
        block,
        "rawBufferLoad.i32",
        Attr::ReadOnly,
        result,
        139,
        &[handle, address, undef, mask, align],
    );
    s.m.extract(block, r, 0)
}

fn vertex_shader(layout: Layout, outputs: Vec<SigElement>, prims: Vec<SigElement>) -> HostShader {
    let mut s = Shader::new(false);
    s.flags |= flags::RAW_BUFFERS;
    let b = s.entry;
    let input = |name: &str, kind, row| SigElement {
        name: name.into(),
        index: 0,
        kind,
        comp: 5,
        interp: 0,
        row: Some(row),
        col: 0,
        cols: 1,
        usage: 1,
        half: false,
    };
    s.inputs = vec![input("SV_VertexID", 1, 0), input("SV_InstanceID", 2, 1)];
    let mut ids = Vec::new();
    for id in 0..2 {
        let args = [s.m.i32(id), s.m.i32(0), s.m.i8(0), s.m.undef(s.t.i32)];
        ids.push(s.op(b, "loadInput.i32", Attr::ReadNone, s.t.i32, 4, &args));
    }
    let three = s.m.i32(3);
    let primitive = s.m.bin(b, Bin::UDiv, ids[0], three);
    let corner = s.m.bin(b, Bin::URem, ids[0], three);
    let record_size = s.m.i32(layout.bytes());
    let record = s.m.bin(b, Bin::Mul, ids[1], record_size);
    let handle = s.root_srv_handle(VERTEX_SRV);
    let two = s.m.i32(2);
    let prim_off = s.m.bin(b, Bin::Shl, primitive, two);
    let at = s.m.bin(b, Bin::Add, record, prim_off);

    // Single 4-byte packed index fetch: bit 24 marks a valid, in-range, non-degenerate triangle.
    let packed = load(&mut s, b, handle, at);
    let zero = s.m.i32(0);
    let valid_mask = s.m.i32(0x0100_0000);
    let valid_bit = s.m.bin(b, Bin::And, packed, valid_mask);
    let valid = s.m.cmp(b, super::bitcode::pred::NE, valid_bit, zero);

    let b_valid = s.m.new_block();
    let b_culled = s.m.new_block();
    let b_exit = s.m.new_block();
    s.m.terminate(b, Term::CondBr(valid, b_valid, b_culled));

    // Valid path: extract only this corner's 8-bit vertex index and pull attributes.
    let shift = s.m.bin(b_valid, Bin::Shl, corner, three);
    let shifted = s.m.bin(b_valid, Bin::LShr, packed, shift);
    let mask_ff = s.m.i32(0xFF);
    let vertex = s.m.bin(b_valid, Bin::And, shifted, mask_ff);

    let nvertex = outputs.len();
    let v_offsets: Vec<u32> = (0..outputs.len()).map(|i| element_offset(&outputs, i)).collect();
    let p_offsets: Vec<u32> = (0..prims.len()).map(|i| element_offset(&prims, i)).collect();
    let primitive_row = outputs
        .iter()
        .filter_map(|e| e.row)
        .max()
        .map_or(0, |r| r + 1);
    let zero_f32 = s.m.cast(b_culled, Cast::Bitcast, zero, s.t.f32);
    let one_bits = s.m.i32(1.0f32.to_bits());
    let one_f32 = s.m.cast(b_culled, Cast::Bitcast, one_bits, s.t.f32);

    for (id, mut e) in outputs.into_iter().chain(prims).enumerate() {
        let is_primitive = id >= nvertex;
        let (idx, stride, offset) = if is_primitive {
            (
                primitive,
                layout.primitive_stride,
                layout.primitive_base() + p_offsets[id - nvertex],
            )
        } else {
            (
                vertex,
                layout.vertex_stride,
                layout.vertex_base() + v_offsets[id],
            )
        };
        if is_primitive {
            e.row = e.row.map(|r| primitive_row + r);
        }
        e.interp = if e.kind == 3 {
            4
        } else if is_primitive || e.comp != 9 {
            1
        } else {
            2
        };
        e.usage = (1 << e.cols) - 1;
        for col in 0..e.cols {
            let k = s.m.i32(stride);
            let addr = s.m.bin(b_valid, Bin::Mul, idx, k);
            let addr = s.m.bin(b_valid, Bin::Add, record, addr);
            let k = s.m.i32(offset + u32::from(col) * 4);
            let addr = s.m.bin(b_valid, Bin::Add, addr, k);
            let bits = load(&mut s, b_valid, handle, addr);
            let (suffix, value, culled_value) = if e.comp == 9 {
                let cv = if e.kind == 3 && col == 3 { one_f32 } else { zero_f32 };
                ("f32", s.m.cast(b_valid, Cast::Bitcast, bits, s.t.f32), cv)
            } else {
                let cv = if e.kind == 3 && col == 3 { s.m.i32(1.0f32.to_bits()) } else { zero };
                ("i32", bits, cv)
            };
            let op_name = format!("storeOutput.{suffix}");
            let valid_args = [s.m.i32(id as u32), s.m.i32(0), s.m.i8(col), value];
            s.op(b_valid, &op_name, Attr::NoUnwind, s.t.void, 5, &valid_args);
            let culled_args = [s.m.i32(id as u32), s.m.i32(0), s.m.i8(col), culled_value];
            s.op(b_culled, &op_name, Attr::NoUnwind, s.t.void, 5, &culled_args);
        }
        s.outputs.push(e);
    }
    s.m.terminate(b_valid, Term::Br(b_exit));
    s.m.terminate(b_culled, Term::Br(b_exit));
    s.m.terminate(b_exit, Term::Ret);
    HostShader {
        stage: HwStage::Vs,
        dxil: s.finish(),
        user_data: vec![],
        samplers: vec![],
        static_samplers: vec![],
        root_cbvs: vec![],
        root_srvs: vec![VERTEX_SRV],
        root_uavs: vec![],
        root_indexed_views: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_mesh_layout_uses_4_bytes_per_primitive() {
        let layout = Layout {
            vertices: 64,
            primitives: 128,
            vertex_stride: 32,
            primitive_stride: 16,
        };
        assert_eq!(layout.vertex_base(), 512);
        assert_eq!(layout.primitive_base(), 512 + 64 * 32);
        assert_eq!(layout.bytes(), 512 + 64 * 32 + 128 * 16);
    }

    #[cfg(windows)]
    #[test]
    fn packed_vertex_puller_compiles_on_host_gpu() {
        let Ok(host) = super::super::host::Host::new(false) else {
            return;
        };
        let layout = Layout {
            vertices: 64,
            primitives: 64,
            vertex_stride: 24,
            primitive_stride: 4,
        };
        let outputs = vec![
            SigElement {
                name: "SV_Position".into(),
                index: 0,
                kind: 3,
                comp: 9,
                interp: 4,
                row: Some(0),
                col: 0,
                cols: 4,
                usage: 0xf,
                half: false,
            },
            SigElement {
                name: "TEXCOORD".into(),
                index: 0,
                kind: 0,
                comp: 9,
                interp: 2,
                row: Some(1),
                col: 0,
                cols: 2,
                usage: 0x3,
                half: false,
            },
        ];
        let prims = vec![SigElement {
            name: "PRIM".into(),
            index: 0,
            kind: 0,
            comp: 5,
            interp: 1,
            row: Some(0),
            col: 0,
            cols: 1,
            usage: 0x1,
            half: false,
        }];
        let vs = vertex_shader(layout, outputs, prims);
        let ps = super::super::host::stub_ps();
        host.pipeline(&vs, &ps)
            .expect("packed 4-byte vertex puller PSO must compile cleanly on RX 580");
    }
}
