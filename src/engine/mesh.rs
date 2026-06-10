use gl::types::*;
use std::mem;
use std::ptr;

/// Number of floats per vertex: pos(3) + uv(2) + light(1) + alpha(1)
pub const FLOATS_PER_VERTEX: usize = 7;

/// CPU-side mesh data. Built on worker threads, uploaded on the main thread.
#[derive(Default)]
pub struct MeshData {
    pub vertices: Vec<f32>,
    pub indices: Vec<u32>,
}

/// GPU mesh: VAO + interleaved VBO + element buffer.
/// Indexed quads use 4 vertices per face instead of 6, and the compact
/// 7-float vertex layout is ~42% smaller than the old 12-float one,
/// cutting per-face GPU memory by ~61% overall.
pub struct Mesh {
    pub vao: u32,
    vbo: u32,
    ebo: u32,
    count: i32,
}

impl Mesh {
    /// Returns the number of indices in this mesh.
    #[allow(dead_code)]
    pub fn index_count(&self) -> i32 {
        self.count
    }

    pub fn from_data(data: &MeshData) -> Self {
        debug_assert!(
            data.vertices.len() % FLOATS_PER_VERTEX == 0,
            "vertex slice must be a multiple of {} (pos3+uv2+light1+alpha1)",
            FLOATS_PER_VERTEX
        );
        unsafe {
            let (mut vao, mut vbo, mut ebo) = (0, 0, 0);
            gl::GenVertexArrays(1, &mut vao);
            gl::GenBuffers(1, &mut vbo);
            gl::GenBuffers(1, &mut ebo);

            gl::BindVertexArray(vao);

            gl::BindBuffer(gl::ARRAY_BUFFER, vbo);
            gl::BufferData(
                gl::ARRAY_BUFFER,
                (data.vertices.len() * mem::size_of::<f32>()) as isize,
                data.vertices.as_ptr() as *const _,
                gl::STATIC_DRAW,
            );

            gl::BindBuffer(gl::ELEMENT_ARRAY_BUFFER, ebo);
            gl::BufferData(
                gl::ELEMENT_ARRAY_BUFFER,
                (data.indices.len() * mem::size_of::<u32>()) as isize,
                data.indices.as_ptr() as *const _,
                gl::STATIC_DRAW,
            );

            let stride = (FLOATS_PER_VERTEX * mem::size_of::<f32>()) as GLsizei;
            // Position: location 0
            gl::VertexAttribPointer(0, 3, gl::FLOAT, gl::FALSE, stride, ptr::null());
            gl::EnableVertexAttribArray(0);
            // UV: location 1
            gl::VertexAttribPointer(1, 2, gl::FLOAT, gl::FALSE, stride, (3 * mem::size_of::<f32>()) as *const _);
            gl::EnableVertexAttribArray(1);
            // Light + alpha: location 2
            gl::VertexAttribPointer(2, 2, gl::FLOAT, gl::FALSE, stride, (5 * mem::size_of::<f32>()) as *const _);
            gl::EnableVertexAttribArray(2);

            Mesh { vao, vbo, ebo, count: data.indices.len() as i32 }
        }
    }

    pub unsafe fn draw(&self) {
        gl::BindVertexArray(self.vao);
        gl::DrawElements(gl::TRIANGLES, self.count, gl::UNSIGNED_INT, ptr::null());
    }
}

impl Drop for Mesh {
    fn drop(&mut self) {
        unsafe {
            gl::DeleteVertexArrays(1, &self.vao);
            gl::DeleteBuffers(1, &self.vbo);
            gl::DeleteBuffers(1, &self.ebo);
        }
    }
}
